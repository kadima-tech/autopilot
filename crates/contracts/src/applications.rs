//! A project's applications (`applications.ts`): the products a project
//! contains, project-wide and named by id wherever they appear.

use crate::contract;

pub const APPLICATION_NAME_MAX: usize = 60;
pub const APPLICATIONS_MAX: usize = 20;

#[contract]
pub struct ProjectApplication {
    #[contract(trim, min = 1, max = 64)]
    pub id: String,
    #[contract(trim, min = 1, max = APPLICATION_NAME_MAX)]
    pub name: String,
    /// The project repository the application's code lives in; absent means
    /// the project's only (or first) repository.
    #[contract(trim, min = 1, max = 64)]
    pub repo_id: Option<String>,
}
