//! The schema enforces the domain's invariants on its own, even against
//! writes that bypass the Rust types entirely.

use sqlx::PgPool;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0$Gx3eHQ0FbBg6Uvv3M4Q8o6UsOn9BlnN6IXMxI3c4aAo";

/// Inserts a raw user row, returning the violated constraint, if any.
async fn insert_user(
    pool: &PgPool,
    username: &str,
    email: Option<&str>,
    display_name: Option<&str>,
) -> Option<String> {
    sqlx::query(
        "INSERT INTO users (username, email, display_name, password_hash) VALUES ($1, $2, $3, $4)",
    )
    .bind(username)
    .bind(email)
    .bind(display_name)
    .bind(HASH)
    .execute(pool)
    .await
    .err()
    .map(|err| {
        err.as_database_error()
            .and_then(|e| e.constraint())
            .unwrap_or("?")
            .to_owned()
    })
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn domains_reject_values_the_rust_types_reject(pool: PgPool) {
    assert_eq!(
        insert_user(&pool, "valid_name", Some("a@b.org"), Some("Clara")).await,
        None
    );

    for (username, email, display_name, constraint) in [
        ("x", None, None, "username_format"),
        ("has space", None, None, "username_format"),
        (
            "ok_user1",
            Some("not-an-email"),
            None,
            "email_address_format",
        ),
        ("ok_user2", Some("a@b."), None, "email_address_format"),
        ("ok_user3", None, Some(" padded "), "display_name_format"),
        ("ok_user4", None, Some(""), "display_name_format"),
        ("ok_user5", None, Some("bell\u{7}"), "display_name_format"),
    ] {
        assert_eq!(
            insert_user(&pool, username, email, display_name)
                .await
                .as_deref(),
            Some(constraint),
            "{username:?} / {email:?} / {display_name:?}"
        );
    }
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn uniqueness_ignores_case(pool: PgPool) {
    assert_eq!(
        insert_user(&pool, "Clara", Some("Clara@Example.org"), None).await,
        None
    );
    assert_eq!(
        insert_user(&pool, "clara", None, None).await.as_deref(),
        Some("users_username_key")
    );
    assert_eq!(
        insert_user(&pool, "other", Some("clara@example.org"), None)
            .await
            .as_deref(),
        Some("users_email_key")
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn invite_redemptions_are_all_or_nothing(pool: PgPool) {
    insert_user(&pool, "admin", None, None).await;
    let code = "0123456789abcdef0123456789abcdef";
    let half_redeemed =
        sqlx::query("INSERT INTO invites (code, created_by, used_at) VALUES ($1, 1, now())")
            .bind(code)
            .execute(&pool)
            .await
            .unwrap_err();
    assert_eq!(
        half_redeemed
            .as_database_error()
            .and_then(|e| e.constraint()),
        Some("invites_redemption_complete")
    );

    let bad_code = sqlx::query("INSERT INTO invites (code, created_by) VALUES ('NOT-HEX', 1)")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        bad_code.as_database_error().and_then(|e| e.constraint()),
        Some("invite_code_format")
    );
}
