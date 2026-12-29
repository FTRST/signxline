//! Fixtures shared by the two migration tests.
pub const OLD_MEMBERS: &str = "
    INSERT INTO account (id, name, wrapped_key, settings, created_at)
    VALUES ('a','A','{}','{}','2026-01-01'), ('b','B','{}','{}','2026-01-01');
    INSERT INTO app_user (id, email, name, status, created_at)
    VALUES ('u','u@example.test','U','active','2026-01-01');
    INSERT INTO membership VALUES ('u','a',TRUE,'admin'), ('u','b',FALSE,'sender');
    INSERT INTO integration_key (id, account_id, name, redirect_uris, allowed_scopes, created_at)
    VALUES ('k','a','key','[]','[]','2026-01-01');
    INSERT INTO console_ticket (ticket_hash, issuer_id, client_id, account_id, kind, settings, expires_at)
    VALUES ('ticket','u','k','a','console','{}','2026-01-01');
    INSERT INTO console_visit (id,secret_hash,issuer_id,client_id,account_id,kind,settings,start_step,current_step,started_at,last_active_at)
    VALUES ('v','secret','u','k','a','console','{}','start','start','2026-01-01','2026-01-01');";

pub const UPGRADED: &str = "
    SELECT count(*) FROM membership m
    JOIN permission_profile p ON p.id = m.profile_id AND p.account_id = m.account_id
    WHERE EXISTS (SELECT 1 FROM console_ticket t JOIN console_visit v ON v.issuer_id=t.issuer_id
      WHERE t.issuer_id=m.user_id AND t.account_id='a' AND v.id='v')
      AND m.status = 'active' AND m.added_at IS NULL
      AND ((m.account_id = 'a' AND p.builtin = 'admin' AND m.is_default)
        OR (m.account_id = 'b' AND p.builtin = 'sender' AND NOT m.is_default))";

pub const BUILTINS: &str = "
    SELECT (SELECT count(*) FROM permission_profile),
           (SELECT count(*) FROM user_group g LEFT JOIN permission_profile p ON p.id = g.profile_id
            WHERE (g.name = 'Everyone' AND g.profile_id IS NULL)
               OR (g.name = 'Administrators' AND p.builtin = 'admin')),
           (SELECT count(*) FROM account_rights)";

pub const OLD_TEMPLATE: &str = "
INSERT INTO envelope (id,account_id,sender_user_id,status,version,folder,created_at,last_status_at,email_subject,email_blurb,purge_state,transform_pdf_fields,kind)
VALUES ('t','a','u','created',1,'drafts','2026-01-01','2026-01-01','','','unpurged',FALSE,'template');
INSERT INTO template (envelope_id,name,changed_by,changed_at) VALUES ('t','NDA','u','2026-01-01');";

pub const KEPT: &str = "SELECT count(*) FROM template t JOIN envelope e ON e.id=t.envelope_id
JOIN membership m ON m.user_id=e.sender_user_id AND m.account_id=e.account_id
JOIN app_user u ON u.id=t.changed_by WHERE u.id='u' AND t.name='NDA' AND e.kind='template'";
