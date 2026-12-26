/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use thiserror::Error;

/// Failure of a parse, policy decision, or network operation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum NetError {
    #[error("Invalid URL: {0}")]
    InvalidUrl(String),

    #[error("Connection failed: {0}")]
    ConnectionFailed(String),

    #[error("Transport not available: {0}")]
    NotAvailable(String),

    #[error("{0}")]
    Refused(String),
}
