//! Request handlers. Each handler turns an HTTP request into a response
//! and delegates real work to services (added in later phases).

pub mod health;
pub mod home;
