#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    if let Err(message) = native::run() {
        native::fatal(&message);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This native debug panel requires Windows.");
}

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod bridge;
mod chat;
mod chat_match;
mod doctor;
mod growth;
mod mcp;
mod memory;
mod model_tree;
mod models;
#[cfg(windows)]
mod native;
mod permissions;
mod photos;
mod plugins;
mod providers;
mod settings;
mod skills;
mod spoken;
mod tasks;
mod tools;
mod ui;
