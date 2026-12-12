use laravel::auth::{Authenticate, RedirectIfAuthenticated};
use laravel::http::middleware::{LimitBody, PreventRequestForgery, Timeout};
use laravel::prelude::*;

use crate::http::handlers::{
    agent_tables, archived_conversations, artifacts, cloning, conversation_search, conversations, driver_config,
    file_tree, home, mail_connection, mail_recipients, mail_settings, project, project_files, project_home,
    project_memory, project_settings, providers, query_console, session, settings, sql_editor, tables, tool_forms,
};

pub fn routes(route: &mut Router) {
    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/login", session::create);
        route.post("/login", session::store);
    });

    route.middleware(Authenticate).group(|route| {
        route.post("/logout", session::destroy);

        route.get("/", home::show);

        route.prefix("/settings").group(|route| {
            route.put("/account", settings::update_account);
            route.put("/agent", settings::update_agent);
            route.put("/export", settings::update_export);
            route.get("/about", settings::about);
        });

        route.prefix("/mail-settings").group(|route| {
            route.get("/", mail_settings::show);
            route.put("/", mail_settings::update);
            route.post("/test", mail_connection::store);
        });

        route.prefix("/mail-recipients").group(|route| {
            route.get("/", mail_recipients::index);
            route.post("/", mail_recipients::store);
            route.delete("/{recipient}", mail_recipients::destroy);
        });

        route.prefix("/providers").group(|route| {
            route.get("/", providers::index);
            route.post("/", providers::store);
            route.patch("/{provider}", providers::connect);
            route.delete("/{provider}", providers::disconnect);
            route.post("/toggle-model/{provider}", providers::toggle_model);
        });

        route.prefix("/helpers").group(|route| {
            route.get("/database-ms", driver_config::index);
            route.post("/test-connection", driver_config::test_connection);
            route.get("/file-tree", file_tree::index);
        });

        route.prefix("/projects").group(|route| {
            route.get("/", project::index);
            route.post("/store-infos", project::store_infos);
            route.post("/{project}/store-driver-config", project::store_driver_config);
            route.post("/{project}/save-table-infos", project::save_table_infos);
            route.get("/{project}/settings/agent-tables", agent_tables::index);
            route.put(
                "/{project}/settings/agent-tables",
                project_settings::update_agent_tables,
            );
            route.get("/{project}/settings/memory", project_memory::index);
            route.put("/{project}/settings/memory", project_memory::update);
            route.put("/{project}/settings/info", project_settings::update_info);
            route.put("/{project}/settings/database", project_settings::update_database);
            route.delete("/{project}", project::destroy);
            route.post("/{project}/test-connection", driver_config::test_saved);
            route.post("/{project}/open-folder", project::open_folder);
            // A cloning lasts as long as its database: it stops itself once the page stops polling its progress.
            route
                .post("/{project}/save-with-cloning", cloning::store)
                .middleware(Timeout::none());
            // Everyone who reaches the project keeps their own archived conversations.
            route
                .prefix("/{project}/settings/archived-conversations")
                .group(|route| {
                    route.get("/", archived_conversations::index);
                    route.delete("/", archived_conversations::destroy_all);
                    route.patch("/{conversation}/restore", archived_conversations::restore);
                    route.delete("/{conversation}", archived_conversations::destroy);
                });
            route.get("/{project}/cloning/anonymisation", cloning::anonymisation);
            route.get("/{project}/cloning/{cloning}/progress", cloning::progress);
            route.post("/{project}/cloning/{cloning}/cancel", cloning::cancel);
        });

        route.prefix("/conversations/{conversation}").group(|route| {
            route.get("/", conversations::show);
            route.post("/", conversations::update);
            route.delete("/", conversations::destroy);
            route.patch("/archive", archived_conversations::store);
            // An answer lasts as long as the model writes: it goes on once the page stops reading it. A message may join
            // 3 files of 10 MB, sent in Base64.
            route
                .post("/chat", conversations::chat)
                .middleware(Timeout::none())
                .middleware(LimitBody::megabytes(48));
            route.post("/cancel", conversations::cancel);
            route.get("/tool-calls/{tool_call}/record", tool_forms::record_form);
            route.post("/tool-calls/{tool_call}/record", tool_forms::submit_record);
            route.get("/tool-calls/{tool_call}/mail/attachments", tool_forms::mail_attachments);
            route.post("/tool-calls/{tool_call}/mail", tool_forms::submit_mail);
            route.prefix("/tool-calls/{tool_call}/artifact").group(|route| {
                route.get("/results", artifacts::results);
                route.get("/kpis", artifacts::kpis);
                route.get("/chart", artifacts::chart);
                route.get("/profile", artifacts::profile);
                route.get("/record", artifacts::record);
                route.get("/explain", artifacts::explain);
                route.get("/write-preview", artifacts::write_preview);
                route.get("/download", artifacts::download);
            });
        });

        route.prefix("/{project}").group(|route| {
            route.get("/", project_home::show);
            route.get("/conversations", conversations::index);
            route.get("/conversations/search", conversation_search::index);
            route.post("/conversations", conversations::store);
            route.get("/chat/{conversation}", conversations::page);
            route.get("/files", project_files::index);
            route.post("/disconnect", project_home::disconnect);
            route.get("/tables/{table?}", tables::index);
            route.get("/tables/{table}/rows", tables::rows);
            route.get("/tables/{table}/count", tables::count);
            route.get("/tables/{table}/structure", tables::structure);
            route.get("/tables/{table}/outline", tables::outline);
            route.get("/tables/{table}/definition", tables::definition);
            route.get("/tables/{table}/record", tables::record);
            route.get("/tables/{table}/record-form", tables::record_form);
            route.post("/tables/{table}/records", tables::store_record);
            route.post("/tables/{table}/changes/preview", tables::preview_changes);
            route.post("/tables/{table}/changes", tables::apply_changes);
            // A script runs as long as its statements: it goes on until the database ends it, or the user stops it.
            route
                .post("/database/query", query_console::run)
                .middleware(Timeout::none());
            route
                .post("/database/query/write", query_console::write)
                .middleware(Timeout::none());

            route.prefix("/sql-editor").group(|route| {
                route.get("/", sql_editor::index);
                route.post("/run", sql_editor::run).middleware(Timeout::none());
                route.post("/export", sql_editor::export).middleware(Timeout::none());
                route.post("/explain", sql_editor::explain);
                route.post("/rows", sql_editor::rows).middleware(Timeout::none());
                route.post("/cancel", sql_editor::cancel);
                route.put("/read-only", sql_editor::read_only);
                route.post("/review", sql_editor::review).middleware(Timeout::none());
                route.get("/history", sql_editor::history);
                route.delete("/history", sql_editor::clear_history);
                route.get("/snippets", sql_editor::snippets);
                route.put("/snippets", sql_editor::update_snippets);
                // A file or a folder is named by its path in the folder of the editor, whose slashes stay in the URL:
                // the path ends the URL, and a rename is a PATCH of it.
                route.get("/files", sql_editor::files);
                route.post("/files", sql_editor::store_file);
                route.get("/files/{*file}", sql_editor::show_file);
                route.put("/files/{*file}", sql_editor::update_file);
                route.patch("/files/{*file}", sql_editor::rename_file);
                route.delete("/files/{*file}", sql_editor::destroy_file);
                route.post("/folders", sql_editor::store_folder);
                route.patch("/folders/{*folder}", sql_editor::rename_folder);
                route.delete("/folders/{*folder}", sql_editor::destroy_folder);
            });
        });
    });

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
