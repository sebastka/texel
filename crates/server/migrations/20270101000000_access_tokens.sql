-- Tokens an administrator makes for an assistant to read the server with
-- (`access.rs`, `mcp.rs`). Of the token itself, only the hash is kept.
CREATE TABLE access_tokens (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    token_hash BINARY(32) NOT NULL,
    -- What it is for, as the administrator named it.
    name VARCHAR(100) NOT NULL,
    -- Gone, or no administrator any more: the token opens nothing.
    created_by BIGINT UNSIGNED NOT NULL,
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    expires_at TIMESTAMP(3) NOT NULL,
    used_at TIMESTAMP(3) NULL,
    PRIMARY KEY (id),
    UNIQUE KEY access_tokens_token (token_hash),
    CONSTRAINT access_tokens_created_by FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_bin;
