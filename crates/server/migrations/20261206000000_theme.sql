-- The app's theme each user chose in their account (`auth::THEMES`);
-- NULL: the default one.
ALTER TABLE users
    ADD COLUMN theme VARCHAR(32) NULL;
