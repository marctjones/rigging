/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Resource setup for the Rigging embed host.
//!
//! Servo 0.9 bakes fonts and UA stylesheets into the binary when the `bundled`
//! feature is enabled. The host does not install a second resource reader.

/// Initialize resources before creating Servo.
pub fn init() {
    eprintln!("[RESOURCES] Using Servo's bundled resource reader");
}
