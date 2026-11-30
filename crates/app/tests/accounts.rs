//! Use-case tests against a real, freshly migrated PostgreSQL per test.

use semitone_app::{
    AdminError, App, RegisterError, Registration, Settings, SignInError, StatusChange,
};
use semitone_db::Database;
use semitone_domain::{
    account::{Role, User, Username},
    credentials::{NewPassword, PasswordAttempt},
    invite::{InviteCode, InviteLifetime, InviteStatus},
    registration::{AdmissionDenied, RegistrationOutlook, RegistrationPolicy},
};
use sqlx::PgPool;

const PASSWORD: &str = "correct horse battery";

fn app(pool: PgPool, registration: RegistrationPolicy) -> App {
    App::new(
        Database::from_pool(pool),
        Settings {
            registration,
            sealing_key: None,
            spotify: None,
            musicbrainz: None,
            lastfm: None,
        },
    )
    .expect("app")
}

fn registration(username: &str, invite: Option<&InviteCode>) -> Registration {
    Registration {
        username: Username::parse(username).unwrap(),
        email: None,
        credential: semitone_domain::credentials::Credential::Password(
            NewPassword::new(PASSWORD.into()).unwrap(),
        ),
        invite: invite.cloned(),
    }
}

fn attempt(password: &str) -> PasswordAttempt {
    PasswordAttempt::new(password.into()).unwrap()
}

async fn founder(app: &App) -> User {
    app.accounts()
        .register(registration("founder", None))
        .await
        .expect("founder registers")
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn first_account_founds_the_instance_whatever_the_policy(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::Closed);
    assert_eq!(
        app.accounts().registration_outlook().await.unwrap(),
        RegistrationOutlook::Founder
    );

    let founder = founder(&app).await;
    assert_eq!(founder.role, Role::Admin);

    assert_eq!(
        app.accounts().registration_outlook().await.unwrap(),
        RegistrationOutlook::Closed
    );
    assert!(matches!(
        app.accounts().register(registration("second", None)).await,
        Err(RegisterError::Denied(AdmissionDenied::Closed))
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn open_registration_creates_regular_users(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::Open);
    founder(&app).await;
    let user = app
        .accounts()
        .register(registration("listener", None))
        .await
        .unwrap();
    assert_eq!(user.role, Role::User);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn usernames_are_unique_case_insensitively(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::Open);
    founder(&app).await;
    app.accounts()
        .register(registration("Clara", None))
        .await
        .unwrap();
    assert!(matches!(
        app.accounts().register(registration("clara", None)).await,
        Err(RegisterError::UsernameTaken)
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn invites_are_single_use(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::InviteOnly);
    let admin = founder(&app).await;

    assert!(matches!(
        app.accounts()
            .register(registration("uninvited", None))
            .await,
        Err(RegisterError::Denied(AdmissionDenied::InviteRequired))
    ));

    let invite = app
        .admin()
        .issue_invite(&admin, InviteLifetime::OneWeek)
        .await
        .unwrap();
    let guest = app
        .accounts()
        .register(registration("guest", Some(&invite.code)))
        .await
        .unwrap();

    // A second use fails, and the failed attempt leaves no account behind.
    assert!(matches!(
        app.accounts()
            .register(registration("gatecrasher", Some(&invite.code)))
            .await,
        Err(RegisterError::InvalidInvite)
    ));
    assert!(
        app.accounts()
            .user_by_username(&Username::parse("gatecrasher").unwrap())
            .await
            .unwrap()
            .is_none()
    );

    let invites = app.admin().list_invites(&admin).await.unwrap();
    let status = invites[0].status(time::OffsetDateTime::now_utc());
    assert!(matches!(status, InviteStatus::Redeemed(r) if r.by == guest.id));

    // Redeemed invites are history and cannot be revoked.
    assert!(matches!(
        app.admin().revoke_invite(&admin, &invite.code).await,
        Err(AdminError::InviteNotFound)
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn only_admins_issue_invites(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::Open);
    founder(&app).await;
    let user = app
        .accounts()
        .register(registration("listener", None))
        .await
        .unwrap();
    assert!(matches!(
        app.admin()
            .issue_invite(&user, InviteLifetime::OneDay)
            .await,
        Err(AdminError::Forbidden(_))
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn sign_in_checks_password_and_status(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::Open);
    let admin = founder(&app).await;
    let user = app
        .accounts()
        .register(registration("listener", None))
        .await
        .unwrap();

    assert_eq!(
        app.accounts()
            .sign_in("LISTENER", attempt(PASSWORD))
            .await
            .unwrap()
            .id,
        user.id
    );
    for (login, password) in [
        ("listener", "wrong"),
        ("nobody", PASSWORD),
        ("not a username!", PASSWORD),
    ] {
        assert!(
            matches!(
                app.accounts().sign_in(login, attempt(password)).await,
                Err(SignInError::InvalidCredentials)
            ),
            "{login:?} / {password:?}"
        );
    }

    app.admin()
        .change_status(&admin, user.id, StatusChange::Disable)
        .await
        .unwrap();
    assert!(matches!(
        app.accounts().sign_in("listener", attempt(PASSWORD)).await,
        Err(SignInError::Disabled)
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn the_last_active_admin_is_protected(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::Open);
    let admin = founder(&app).await;

    assert!(matches!(
        app.admin().change_role(&admin, admin.id, Role::User).await,
        Err(AdminError::LastAdmin)
    ));
    assert!(matches!(
        app.admin()
            .change_status(&admin, admin.id, StatusChange::Disable)
            .await,
        Err(AdminError::CannotDisableSelf)
    ));

    // With a second admin, the first may step down.
    let other = app
        .accounts()
        .register(registration("other", None))
        .await
        .unwrap();
    let other = app
        .admin()
        .change_role(&admin, other.id, Role::Admin)
        .await
        .unwrap();
    let demoted = app
        .admin()
        .change_role(&admin, admin.id, Role::Editor)
        .await
        .unwrap();
    assert_eq!(demoted.role, Role::Editor);

    // Now `other` is the last one, and cannot be disabled by anyone.
    let refreshed_admin = app.accounts().user(admin.id).await.unwrap().unwrap();
    assert!(matches!(
        app.admin()
            .change_status(&refreshed_admin, other.id, StatusChange::Disable)
            .await,
        Err(AdminError::Forbidden(_))
    ));
    assert!(matches!(
        app.admin().change_role(&other, other.id, Role::User).await,
        Err(AdminError::LastAdmin)
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn change_password_requires_the_current_one(pool: PgPool) {
    let app = app(pool, RegistrationPolicy::Open);
    let user = founder(&app).await;
    let new = || NewPassword::new("a whole new password".into()).unwrap();

    assert!(matches!(
        app.accounts()
            .change_password(&user, attempt("wrong"), new())
            .await,
        Err(semitone_app::ChangePasswordError::WrongPassword)
    ));
    app.accounts()
        .change_password(&user, attempt(PASSWORD), new())
        .await
        .unwrap();
    assert!(
        app.accounts()
            .sign_in("founder", attempt(PASSWORD))
            .await
            .is_err()
    );
    assert!(
        app.accounts()
            .sign_in("founder", attempt("a whole new password"))
            .await
            .is_ok()
    );
}
