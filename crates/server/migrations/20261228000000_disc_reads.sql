-- Which block of a game's disc is read after which, from earlier plays by
-- anyone (`reads.rs`): browsers read ahead by it. Nothing says who played.
CREATE TABLE disc_reads (
    game_id VARCHAR(64) NOT NULL,
    -- Changes with the disc's files (`reads::version`).
    version CHAR(16) NOT NULL,
    -- Blocks as `reads::Block`; `from_block` 4294967295: the disc put in.
    from_block INT UNSIGNED NOT NULL,
    to_block INT UNSIGNED NOT NULL,
    times INT UNSIGNED NOT NULL,
    PRIMARY KEY (game_id, version, from_block, to_block)
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_bin;
