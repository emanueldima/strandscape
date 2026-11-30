#![cfg_attr(test, allow(dead_code))]

#[cfg(any(target_arch = "wasm32", test))]
mod app;
#[cfg(any(target_arch = "wasm32", test))]
mod camera;
#[cfg(any(target_arch = "wasm32", test))]
mod composer;
#[cfg(any(target_arch = "wasm32", test))]
mod config;
#[cfg(any(target_arch = "wasm32", test))]
mod events;
#[cfg(any(target_arch = "wasm32", test))]
mod geography;
#[cfg(any(target_arch = "wasm32", test))]
mod render;
#[cfg(any(target_arch = "wasm32", test))]
mod scene;
#[cfg(any(target_arch = "wasm32", test))]
mod sculptor;
#[cfg(any(target_arch = "wasm32", test))]
mod text;
#[cfg(any(target_arch = "wasm32", test))]
#[allow(dead_code)] // Standalone tile selection, pending application integration.
mod tile_selection;
#[cfg(any(target_arch = "wasm32", test))]
#[allow(dead_code)] // Standalone tile API, pending application integration.
mod tiles;
#[cfg(target_arch = "wasm32")]
mod web;
