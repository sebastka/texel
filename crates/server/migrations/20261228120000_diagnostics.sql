-- How well games and rooms ran, while an administrator has it recorded
-- (`diagnostics.rs`). Kept 14 days. No chat, no login; addresses shortened.
CREATE TABLE diag_sessions (
    id CHAR(16) NOT NULL,
    -- Unix milliseconds, here and below.
    started_ms BIGINT UNSIGNED NOT NULL,
    -- "room", "game" (played alone) or "test" (the connection test).
    kind VARCHAR(8) NOT NULL,
    -- The room's code.
    room VARCHAR(8) NULL,
    -- The game's title, the last one played.
    subject VARCHAR(255) NULL,
    PRIMARY KEY (id),
    KEY diag_sessions_started (started_ms)
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_bin;

-- Who took part: a room's members by their ids, else one, 0.
CREATE TABLE diag_sides (
    session_id CHAR(16) NOT NULL,
    member TINYINT UNSIGNED NOT NULL,
    -- NULL: a visitor.
    user_id BIGINT UNSIGNED NULL,
    name VARCHAR(255) NOT NULL,
    -- Shortened: "203.0.113.x".
    address VARCHAR(64) NULL,
    joined_ms BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (session_id, member),
    CONSTRAINT diag_sides_session FOREIGN KEY (session_id) REFERENCES diag_sessions (id) ON DELETE CASCADE,
    CONSTRAINT diag_sides_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_bin;

CREATE TABLE diag_events (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    session_id CHAR(16) NOT NULL,
    -- Whose browser says so, or whom the server speaks of.
    member TINYINT UNSIGNED NULL,
    at_ms BIGINT UNSIGNED NOT NULL,
    kind VARCHAR(32) NOT NULL,
    -- JSON.
    data TEXT NOT NULL,
    PRIMARY KEY (id),
    KEY diag_events_session (session_id, kind),
    CONSTRAINT diag_events_session FOREIGN KEY (session_id) REFERENCES diag_sessions (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_bin;
