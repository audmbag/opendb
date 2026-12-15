mod authorization;
mod handle_inertia_requests;

use laravel::http::{Next, middleware};
use laravel::prelude::*;

pub use authorization::{
    active_project, can_clone_project, can_manage_project, can_manage_providers, can_view_conversation_project,
    can_view_project, writable_project,
};
pub use handle_inertia_requests::HandleInertiaRequests;

#[middleware]
pub async fn example_middleware(request: Request, next: Next) -> Response {
    next.run(request).await
}
