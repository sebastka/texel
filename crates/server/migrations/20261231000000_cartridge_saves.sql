-- What a game saves in its cartridge (the memory its battery keeps, then its
-- clock), for each user.
CREATE TABLE cartridge_saves (
    user_id BIGINT UNSIGNED NOT NULL,
    -- "rom-<CRC-32>-<size>", in hexadecimal: the ROM, whatever its file.
    save_key VARCHAR(64) NOT NULL,
    data MEDIUMBLOB NOT NULL,
    saved_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    PRIMARY KEY (user_id, save_key),
    CONSTRAINT cartridge_saves_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_bin;
