/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Desktop-specific servoshell implementation

pub mod app;
pub(crate) mod dialog;
pub mod event_loop;
pub mod keyutils;
pub mod headless_window;
pub mod headed_window;
pub mod host_gui;
pub mod protocols;
pub(crate) mod theme;
pub mod tracing;
