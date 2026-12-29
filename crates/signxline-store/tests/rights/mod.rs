//! Fixtures shared by the two migration tests.
pub const OLD_MEMBERS: &str = "
    INSERT INTO account (id, name, wrapped_key, settings, created_at)
    VALUES ('a','A','{}','{}','2026-01-01'), ('b','B','{}','{}','2026-01-01');
    INSERT INTO app_user (id, email, name, status, created_at)
    VALUES ('u','u@example.test','U','active','2026-01-01');
    INSERT INTO membership VALUES ('u','a',TRUE,'admin'), ('u','b',FALSE,'sender');";

pub const UPGRADED: &str = "
    SELECT count(*) FROM membership m
    JOIN permission_profile p ON p.id = m.profile_id AND p.account_id = m.account_id
    WHERE m.status = 'active' AND m.added_at IS NULL
      AND ((m.account_id = 'a' AND p.builtin = 'admin' AND m.is_default)
        OR (m.account_id = 'b' AND p.builtin = 'sender' AND NOT m.is_default))";

pub const BUILTINS: &str = "
    SELECT (SELECT count(*) FROM permission_profile),
           (SELECT count(*) FROM user_group g LEFT JOIN permission_profile p ON p.id = g.profile_id
            WHERE (g.name = 'Everyone' AND g.profile_id IS NULL)
               OR (g.name = 'Administrators' AND p.builtin = 'admin')),
           (SELECT count(*) FROM account_rights)";
