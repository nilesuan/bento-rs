-- The rows that were there before the checks. Every release so far has given
-- each an address and a name.
SET LOCAL lock_timeout = '5s';
ALTER TABLE users.users
    VALIDATE CONSTRAINT users_has_an_address,
    VALIDATE CONSTRAINT users_has_a_name;
