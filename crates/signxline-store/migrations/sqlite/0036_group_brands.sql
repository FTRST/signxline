-- oldest-server: this
-- The brands that only the members of some groups may choose (#130).
CREATE TABLE group_brand (
    account_id TEXT NOT NULL,
    group_id BIGINT NOT NULL,
    brand_id TEXT NOT NULL REFERENCES brand(id) ON DELETE CASCADE,
    PRIMARY KEY (account_id, group_id, brand_id),
    FOREIGN KEY (account_id, group_id) REFERENCES user_group(account_id, id) ON DELETE CASCADE
);
CREATE INDEX group_brand_brand ON group_brand (brand_id);
