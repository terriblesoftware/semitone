use semitone_domain::account::Role;

/// The `user_role` Postgres enum. Kept private so the domain `Role` stays
/// free of persistence concerns; exhaustive conversions keep them in sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "user_role", rename_all = "lowercase")]
pub(crate) enum DbRole {
    User,
    Editor,
    Admin,
}

impl From<Role> for DbRole {
    fn from(role: Role) -> Self {
        match role {
            Role::User => Self::User,
            Role::Editor => Self::Editor,
            Role::Admin => Self::Admin,
        }
    }
}

impl From<DbRole> for Role {
    fn from(role: DbRole) -> Self {
        match role {
            DbRole::User => Self::User,
            DbRole::Editor => Self::Editor,
            DbRole::Admin => Self::Admin,
        }
    }
}
