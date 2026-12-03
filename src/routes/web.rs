use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;

use crate::http::handlers::login;

pub fn routes(route: &mut Router) {
    route.redirect("/", "/login");
    route.get("/login", login::show);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
