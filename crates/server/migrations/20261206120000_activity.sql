-- What users do, for administrators (`activity.rs`): sign-ins, games
-- started, rooms, changes to memory cards. Kept a year.
CREATE TABLE activity (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    user_id BIGINT UNSIGNED NOT NULL,
    at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    -- "signed-in", "played", "card-renamed"... (`activity::Kind`).
    kind VARCHAR(32) NOT NULL,
    -- The game (its library id), when it is about one.
    game_id VARCHAR(64) NULL,
    -- What it is about, as named then: a game's title, a card's name.
    subject VARCHAR(255) NULL,
    -- More: how they signed in, a card's new name, a save's title.
    detail VARCHAR(255) NULL,
    -- Whose card it was, when not theirs (an administrator's change).
    owner_id BIGINT UNSIGNED NULL,
    PRIMARY KEY (id),
    KEY activity_user (user_id, id),
    KEY activity_at (at),
    CONSTRAINT activity_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE,
    CONSTRAINT activity_owner FOREIGN KEY (owner_id) REFERENCES users (id) ON DELETE SET NULL
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_bin;
