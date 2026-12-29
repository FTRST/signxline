-- oldest-server: this
CREATE TABLE account_rights (
    account_id TEXT PRIMARY KEY REFERENCES account(id)
);
INSERT INTO account_rights SELECT id FROM account;

CREATE TABLE permission_profile (
    id BIGSERIAL PRIMARY KEY CHECK (id > 0),
    account_id TEXT NOT NULL REFERENCES account(id),
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    settings JSONB NOT NULL,
    builtin TEXT CHECK (builtin IN ('admin','sender','viewer')),
    modified_at TIMESTAMPTZ,
    modified_by TEXT REFERENCES app_user(id),
    -- The name at that time: a later one may belong to another account.
    modified_by_name TEXT,
    UNIQUE (account_id, id),
    UNIQUE (account_id, builtin)
);
CREATE UNIQUE INDEX profile_name ON permission_profile (account_id, lower(name));

INSERT INTO permission_profile (account_id, name, builtin, settings)
SELECT id, 'DS Admin', 'admin', '{"allowEnvelopeSending":true,"allowBulkSending":true,"allowApiAccess":true,"allowApiAccessToAccount":true,"disableDocumentUpload":false,"allowApiSendingOnBehalfOfOthers":true,"allowAccountManagement":true}' FROM account;
INSERT INTO permission_profile (account_id, name, builtin, settings)
SELECT id, 'DS Sender', 'sender', '{"allowEnvelopeSending":true,"allowBulkSending":true,"allowApiAccess":true,"allowApiAccessToAccount":true,"disableDocumentUpload":false,"allowApiSendingOnBehalfOfOthers":false,"allowAccountManagement":false}' FROM account;
INSERT INTO permission_profile (account_id, name, builtin, settings)
SELECT id, 'DS Viewer', 'viewer', '{"allowEnvelopeSending":false,"allowBulkSending":false,"allowApiAccess":true,"allowApiAccessToAccount":true,"disableDocumentUpload":true,"allowApiSendingOnBehalfOfOthers":false,"allowAccountManagement":false}' FROM account;

CREATE TABLE user_group (
    id BIGSERIAL PRIMARY KEY CHECK (id > 0),
    account_id TEXT NOT NULL REFERENCES account(id),
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    builtin TEXT CHECK (builtin IN ('everyone','administrators')),
    profile_id BIGINT,
    UNIQUE (account_id, id),
    UNIQUE (account_id, builtin),
    FOREIGN KEY (account_id, profile_id) REFERENCES permission_profile(account_id, id)
);
CREATE UNIQUE INDEX group_name ON user_group (account_id, lower(name));
INSERT INTO user_group (account_id, name, builtin)
SELECT id, 'Everyone', 'everyone' FROM account;
INSERT INTO user_group (account_id, name, builtin, profile_id)
SELECT account_id, 'Administrators', 'administrators', id FROM permission_profile WHERE builtin = 'admin';

ALTER TABLE membership
    ADD COLUMN status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('invited','active','closed')),
    ADD COLUMN profile_id BIGINT,
    ADD COLUMN added_at TIMESTAMPTZ,
    ADD COLUMN closed_at TIMESTAMPTZ,
    ADD FOREIGN KEY (account_id, profile_id) REFERENCES permission_profile(account_id, id);
UPDATE membership m SET profile_id = p.id FROM permission_profile p
WHERE p.account_id = m.account_id AND p.builtin = m.role;
ALTER TABLE membership ALTER COLUMN profile_id SET NOT NULL, DROP COLUMN role;

CREATE INDEX membership_account ON membership (account_id, status);
CREATE VIEW member_profile AS
SELECT m.*, p.builtin, p.settings FROM membership m
JOIN permission_profile p ON p.account_id = m.account_id AND p.id = m.profile_id;

CREATE TABLE group_member (
    account_id TEXT NOT NULL,
    group_id BIGINT NOT NULL,
    user_id TEXT NOT NULL,
    PRIMARY KEY (account_id, group_id, user_id),
    FOREIGN KEY (account_id, group_id) REFERENCES user_group(account_id, id) ON DELETE CASCADE,
    FOREIGN KEY (user_id, account_id) REFERENCES membership(user_id, account_id) ON DELETE CASCADE
);
CREATE TABLE user_authorization (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    task_source TEXT,
    task_type TEXT,
    permission TEXT NOT NULL CHECK (permission IN ('manage','edit','send')),
    start_at TIMESTAMPTZ,
    end_at TIMESTAMPTZ,
    UNIQUE (account_id, principal_id, agent_id),
    FOREIGN KEY (principal_id, account_id) REFERENCES membership(user_id, account_id) ON DELETE CASCADE,
    FOREIGN KEY (agent_id, account_id) REFERENCES membership(user_id, account_id) ON DELETE CASCADE
);
CREATE TABLE invitation_mail (
    account_id TEXT NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    sent_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX invitation_hour ON invitation_mail(account_id, sent_at);
CREATE TABLE invitation (
    access_hash TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account(id),
    user_id TEXT,
    name TEXT NOT NULL,
    email TEXT NOT NULL,
    profile_id BIGINT NOT NULL,
    code_hash BYTEA UNIQUE,
    expires_at TIMESTAMPTZ,
    added_at TIMESTAMPTZ NOT NULL,
    closed_at TIMESTAMPTZ,
    FOREIGN KEY (account_id, profile_id) REFERENCES permission_profile(account_id, id),
    FOREIGN KEY (user_id, account_id) REFERENCES membership(user_id, account_id) ON DELETE CASCADE
);
CREATE TABLE invitation_group (
    account_id TEXT NOT NULL,
    invitation_id TEXT NOT NULL REFERENCES invitation(id) ON DELETE CASCADE,
    group_id BIGINT NOT NULL,
    PRIMARY KEY (invitation_id,group_id),
    FOREIGN KEY (account_id,group_id) REFERENCES user_group(account_id,id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX invitation_email ON invitation (account_id, lower(email));
CREATE INDEX group_member_user ON group_member (user_id, account_id);
CREATE INDEX authorization_agent ON user_authorization (agent_id, account_id);
CREATE INDEX invitation_user ON invitation (user_id, account_id);
