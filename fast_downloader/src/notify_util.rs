//! Completion used to raise a Windows toast. That path launches PowerShell,
//! which flashes a second notice on top of the in-app "download complete" window.

use crate::settings::Locale;

pub fn download_completed(_filename: &str, _locale: Locale) {}
