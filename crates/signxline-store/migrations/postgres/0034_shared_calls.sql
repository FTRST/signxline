-- oldest-server: 0033
-- Calls taken by all server processes in the current window of each limit.
CREATE TABLE account_calls (
    account_id TEXT NOT NULL REFERENCES account(id),
    seconds BIGINT NOT NULL,
    window_end BIGINT NOT NULL,
    taken BIGINT NOT NULL CHECK (taken >= 0),
    PRIMARY KEY (account_id, seconds)
);
