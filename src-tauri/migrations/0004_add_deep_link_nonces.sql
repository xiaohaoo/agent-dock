CREATE TABLE deep_link_nonces
(
    nonce        TEXT NOT NULL PRIMARY KEY,
    operation_id TEXT NOT NULL UNIQUE,
    kind         TEXT NOT NULL CHECK (kind IN ('provider', 'mcp', 'prompt')),
    payload_hash TEXT NOT NULL CHECK (length(payload_hash) = 64),
    expires_at   INTEGER NOT NULL,
    created_at   INTEGER NOT NULL,
    FOREIGN KEY (operation_id) REFERENCES operations (operation_id)
);

CREATE INDEX idx_deep_link_nonces_expires_at ON deep_link_nonces (expires_at);
