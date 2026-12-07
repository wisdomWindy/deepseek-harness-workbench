#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_setup;
mod app;
mod attachments;
mod backup;
mod confirmations;
mod conversation;
mod document_text;
mod dsh_extensions;
mod engine;
mod install_data;
mod local_credentials;
mod managed_skills;
mod memory_retrieval;
mod mcp;
mod process_guard;
mod project_presentation;
#[cfg(windows)]
mod project_window;
#[cfg(windows)]
mod runtime_session;
mod replay;
mod store;
mod task_records;
mod template_import;
mod updates;
mod voice;
mod workspace;

fn main() {
    app::run();
}
