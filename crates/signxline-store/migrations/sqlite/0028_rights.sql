-- oldest-server: this
CREATE TABLE account_rights (
    account_id TEXT PRIMARY KEY REFERENCES account(id)
);
INSERT INTO account_rights SELECT id FROM account;

CREATE TABLE permission_profile (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id > 0),
    account_id TEXT NOT NULL REFERENCES account(id),
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    settings TEXT NOT NULL,
    builtin TEXT CHECK (builtin IN ('admin','sender','viewer')),
    modified_at TEXT,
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
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id > 0),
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

-- Save the children before DROP cascades to them.
CREATE TEMP TABLE saved_ticket AS SELECT * FROM console_ticket;
CREATE TEMP TABLE saved_visit AS SELECT * FROM console_visit;
CREATE TABLE new_membership (
    user_id TEXT NOT NULL REFERENCES app_user(id),
    account_id TEXT NOT NULL REFERENCES account(id),
    is_default INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('invited','active','closed')),
    profile_id INTEGER NOT NULL,
    added_at TEXT,
    closed_at TEXT,
    PRIMARY KEY (user_id, account_id),
    FOREIGN KEY (account_id, profile_id) REFERENCES permission_profile(account_id, id)
);
INSERT INTO new_membership (user_id, account_id, is_default, profile_id)
SELECT m.user_id, m.account_id, m.is_default, p.id FROM membership m
LEFT JOIN permission_profile p ON p.account_id = m.account_id AND p.builtin = m.role;
DROP TABLE membership;
ALTER TABLE new_membership RENAME TO membership;
CREATE UNIQUE INDEX membership_one_default ON membership (user_id) WHERE is_default = 1;
INSERT INTO console_ticket SELECT * FROM saved_ticket;
INSERT INTO console_visit SELECT * FROM saved_visit;
DROP TABLE saved_ticket;
DROP TABLE saved_visit;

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
    start_at TEXT,
    end_at TEXT,
    UNIQUE (account_id, principal_id, agent_id),
    FOREIGN KEY (principal_id, account_id) REFERENCES membership(user_id, account_id) ON DELETE CASCADE,
    FOREIGN KEY (agent_id, account_id) REFERENCES membership(user_id, account_id) ON DELETE CASCADE
);
CREATE TABLE invitation_mail (
    account_id TEXT NOT NULL REFERENCES account(id) ON DELETE CASCADE,
    sent_at TEXT NOT NULL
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
    code_hash BLOB UNIQUE,
    expires_at TEXT,
    added_at TEXT NOT NULL,
    closed_at TEXT,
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
