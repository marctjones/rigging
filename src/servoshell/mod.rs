/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Servoshell Embedding Code
//!
//! This module contains code forked from servo/ports/servoshell with browser
//! chrome removed. It provides the core embedding functionality for Servo.

pub mod running_app_state;
pub mod window;
pub mod desktop;
pub mod stubs;
pub mod parser;
pub mod resources;
pub mod control;
pub mod webdriver;
