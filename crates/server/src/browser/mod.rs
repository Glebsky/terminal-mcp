//! The browser trial (SPEC-011 R4b): built only with the `browser-trial` feature, never advertised by the
//! ordinary build until the owner decides between a full port and a Node component.
// Parts are added task by task; the tools that use them come with the trial build.
#![allow(dead_code)]
pub mod policy;
