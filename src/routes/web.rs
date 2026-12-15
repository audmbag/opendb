use laravel::auth::{Authenticate, RedirectIfAuthenticated};
use laravel::http::middleware::{LimitBody, LimitUploads, PreventRequestForgery, Timeout};
use laravel::prelude::*;

use crate::http::handlers::{
    agent_tables, archived_conversations, artifacts, cloning, conversation_search, conversations, driver_config, erd,
    erd_assistant, exports, file_tree, grants, home, imports, mail_connection, mail_recipients, mail_settings,
    mcp_tokens, project, project_files, project_home, project_memory, project_settings, providers, query_console,
    roles, session, settings, sql_editor, table_assistant, table_design, tables, tool_forms, usage, users,
};
use crate::http::middleware::{
    active_project, can_clone_project, can_manage_project, can_manage_providers, can_view_conversation_project,
    can_view_project, writable_project,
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

        route.prefix("/mcp-tokens").group(|route| {
            route.get("/", mcp_tokens::index);
            route.post("/", mcp_tokens::store);
            route.delete("/{mcp_token}", mcp_tokens::destroy);
        });

        route.get("/providers", providers::index);

        route.middleware(can_manage_providers).group(|route| {
            route.get("/settings/usage", usage::index);
        });

        route
            .prefix("/providers")
            .middleware(can_manage_providers)
            .group(|route| {
                route.post("/", providers::store);
                route.patch("/{provider}", providers::connect);
                route.delete("/{provider}", providers::disconnect);
                route.post("/{provider}/refresh", providers::refresh);
                route.post("/toggle-model/{provider}", providers::toggle_model);
            });

        route.prefix("/users").group(|route| {
            route.get("/", users::index);
            route.post("/", users::store);
            route.put("/{user}", users::update);
            route.delete("/{user}", users::destroy);
        });

        route.prefix("/roles").group(|route| {
            route.get("/", roles::index);
            route.post("/", roles::store);
            route.put("/{access_role}", roles::update);
            route.delete("/{access_role}", roles::destroy);
        });

        route.prefix("/grants").group(|route| {
            route.get("/", grants::index);
            route.post("/", grants::store);
            route.delete("/", grants::destroy);
            route.get("/catalog", grants::catalog);
            route.get("/projects/{project}", grants::project);
        });

        route.prefix("/helpers").group(|route| {
            route.get("/database-ms", driver_config::index);
            route.post("/test-connection", driver_config::test_connection);
            route.get("/file-tree", file_tree::index);
        });

        route.prefix("/projects").group(|route| {
            route.get("/", project::index);
            route.post("/store-infos", project::store_infos);

            route
                .prefix("/{project}")
                .middleware(can_manage_project)
                .group(|route| {
                    route.post("/store-driver-config", project::store_driver_config);
                    route.post("/save-table-infos", project::save_table_infos);
                    route.get("/settings/agent-tables", agent_tables::index);
                    route.put("/settings/agent-tables", project_settings::update_agent_tables);
                    route.get("/settings/memory", project_memory::index);
                    route.put("/settings/memory", project_memory::update);
                    route.put("/settings/info", project_settings::update_info);
                    route.put("/settings/database", project_settings::update_database);
                    route.put("/settings/read-only", project_settings::update_read_only);
                    route.delete("/", project::destroy);
                    route.post("/test-connection", driver_config::test_saved);
                    route.post("/open-folder", project::open_folder);
                    route.middleware(can_clone_project).group(|route| {
                        // A cloning lasts as long as its database: it stops itself once the page stops polling its
                        // progress.
                        route
                            .post("/save-with-cloning", cloning::store)
                            .middleware(Timeout::none());
                        route.get("/cloning/anonymisation", cloning::anonymisation);
                        route.get("/cloning/{cloning}/progress", cloning::progress);
                        route.post("/cloning/{cloning}/cancel", cloning::cancel);
                    });
                });

            // Everyone who reaches the project keeps their own archived conversations.
            route
                .prefix("/{project}/settings/archived-conversations")
                .middleware(can_view_project)
                .group(|route| {
                    route.get("/", archived_conversations::index);
                    route.delete("/", archived_conversations::destroy_all);
                    route.patch("/{conversation}/restore", archived_conversations::restore);
                    route.delete("/{conversation}", archived_conversations::destroy);
                });
        });

        route
            .prefix("/conversations/{conversation}")
            .middleware(can_view_conversation_project)
            .group(|route| {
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
                route.get("/files/{message}/{index}", conversations::file);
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

        let open_project = (active_project, can_view_project);
        route.prefix("/{project}").middleware(open_project).group(|route| {
            route.get("/", project_home::show);
            route.get("/conversations", conversations::index);
            route.get("/conversations/search", conversation_search::index);
            route.post("/conversations", conversations::store);
            route.get("/chat/{conversation}", conversations::page);
            route.get("/files", project_files::index);
            route.post("/disconnect", project_home::disconnect);
            route.get("/schema/database", erd::database_schema);
            route.get("/schema/table/{table}", erd::table_schema);
            route.get("/erd", erd::index);
            route.put("/erd/layout", erd::save_layout);
            route.post("/erd/export", erd::export);
            // The assistant answers as long as the model writes; a message may join 3 pictures of 10 MB, in Base64.
            route
                .post("/erd/assistant/chat", erd_assistant::chat)
                .middleware(Timeout::none())
                .middleware(LimitBody::megabytes(48));
            route.post("/erd/assistant/preview", erd_assistant::preview);
            route.get("/tables/{table?}", tables::index);
            route.get("/tables/{table}/rows", tables::rows);
            route.get("/tables/{table}/count", tables::count);
            route.get("/tables/{table}/structure", tables::structure);
            route.get("/tables/{table}/outline", tables::outline);
            route.get("/tables/{table}/definition", tables::definition);
            route.get("/tables/{table}/record", tables::record);
            route.get("/tables/{table}/record-form", tables::record_form);
            route.get("/tables/{table}/profile", table_assistant::profile);
            // The helpers of the agent answer as long as the model writes.
            route
                .post("/tables/{table}/ai/filter", table_assistant::filter)
                .middleware(Timeout::none());
            route
                .post("/tables/{table}/ai/insights", table_assistant::insights)
                .middleware(Timeout::none());
            route
                .post("/tables/{table}/ai/indexes", table_assistant::indexes)
                .middleware(Timeout::none());
            route
                .post("/tables/{table}/ai/chat", table_assistant::chat)
                .middleware(Timeout::none());
            // What changes the database, refused while the project is read-only.
            route.middleware(writable_project).group(|route| {
                route.post("/tables", table_design::store);
                route.post("/tables/preview", table_design::preview_create);
                route
                    .post("/tables/ai/design", table_design::design)
                    .middleware(Timeout::none());
                route.get("/tables/{table}/design", table_design::show);
                route.post("/tables/{table}/design/preview", table_design::preview_update);
                route.put("/tables/{table}/design", table_design::update);
                route.post(
                    "/tables/{table}/columns/move/preview",
                    table_design::preview_column_move,
                );
                route.post("/tables/{table}/columns/move", table_design::move_column);
                route.post("/tables/{table}/rename", table_design::rename);
                route.post("/tables/{table}/duplicate", table_design::duplicate);
                route.post("/tables/{table}/truncate", table_design::truncate);
                route.delete("/tables/{table}", table_design::destroy);
                route.post("/tables/{table}/records", tables::store_record);
                route.post("/tables/{table}/changes/preview", tables::preview_changes);
                route.post("/tables/{table}/changes", tables::apply_changes);
                // An import lasts as long as the database takes; a file sent may weigh up to 256 MB.
                route
                    .post("/tables/{table}/import", imports::csv)
                    .middleware(Timeout::none())
                    .middleware(LimitUploads::megabytes(256));
                route
                    .post("/import", imports::script)
                    .middleware(Timeout::none())
                    .middleware(LimitUploads::megabytes(256));
            });
            // An export lasts as long as the database takes.
            route
                .get("/tables/{table}/export", exports::table)
                .middleware(Timeout::none());
            route.post("/export", exports::database).middleware(Timeout::none());
            // A script runs as long as its statements: it goes on until the database ends it, or the user stops it.
            route
                .post("/database/query", query_console::run)
                .middleware(Timeout::none());
            route.post("/database/query/check", query_console::check);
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
