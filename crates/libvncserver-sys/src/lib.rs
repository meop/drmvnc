//! Raw bindings to LibVNCServer's server half, `rfb/rfb.h`.
#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code
)]
#![allow(clippy::all)]

extern crate libz_sys;

include!(concat!(env!("OUT_DIR"), "/rfb.rs"));
