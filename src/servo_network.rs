/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Install Rigging as Servo's network. Servo keeps CORS, cookies, and redirects.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use servo::net::network_hook::{self, DataRequest, DataResponse, Network};
use servo::{ExtendedUrl, ExtendedUrlParser};

use crate::network::RiggingNetwork;
use crate::policy::Policy;
use crate::types::TransportError;

struct ServoNetwork {
    inner: RiggingNetwork,
}

impl Network for ServoNetwork {
    fn fetch(
        &self,
        request: DataRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DataResponse, String>> + Send + '_>> {
        Box::pin(async move {
            let response = self
                .inner
                .fetch(crate::network::DataRequest {
                    url: request.url,
                    method: request.method,
                    headers: request.headers,
                    body: request.body,
                })
                .await
                .map_err(|error| error.to_string())?;
            Ok(DataResponse {
                url: response.url,
                status: response.status,
                headers: response.headers,
                body: response.body,
            })
        })
    }

    fn read_file(
        &self,
        url: String,
    ) -> Pin<Box<dyn Future<Output = Result<DataResponse, String>> + Send + '_>> {
        Box::pin(async move {
            let response = self
                .inner
                .read_file_url(&url)
                .await
                .map_err(|error| error.to_string())?;
            Ok(DataResponse {
                url: response.url,
                status: response.status,
                headers: response.headers,
                body: response.body,
            })
        })
    }
}

struct ServoUrlParser;

impl ExtendedUrlParser for ServoUrlParser {
    fn parse(&self, input: &str) -> Option<ExtendedUrl> {
        crate::ParsedUrl::parse(input)
            .ok()
            .map(extended_from_parsed)
    }

    fn join(&self, base: &str, input: &str) -> Option<ExtendedUrl> {
        let base = crate::ParsedUrl::parse(base).ok()?;
        base.join(input).ok().map(extended_from_parsed)
    }
}

fn extended_from_parsed(url: crate::ParsedUrl) -> ExtendedUrl {
    ExtendedUrl {
        original: url.serialize(),
        scheme: url.scheme,
        host: url.host,
        port: url.port,
        path: url.path,
        query: url.query,
        fragment: url.fragment,
    }
}

/// Install `policy` as the process network and close UDP until Rigging implements it.
pub fn install_servo_network(policy: Policy) -> Result<(), TransportError> {
    let udp = policy.udp;
    servo::install_extended_url_parser(Arc::new(ServoUrlParser))
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    network_hook::install(Arc::new(ServoNetwork {
        inner: RiggingNetwork::new(policy),
    }))
    .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    servo::net_traits::transport_policy::set_udp_allowed(udp);
    // Page loads use the network hook. Any Servo path that still dials is refused.
    crate::servo_dialers::refuse_servo_dials()
}
