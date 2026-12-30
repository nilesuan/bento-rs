-- Each person has an address and a name, encrypted or readable (ADR 0184).
-- Until they were encrypted, NOT NULL said so. A row without one is nobody's,
-- and no statement may leave one by mistake: whoever empties a readable
-- address beside its encrypted one would have the trigger take that away too.
-- The next migration checks the rows that are there.
SET LOCAL lock_timeout = '5s';
ALTER TABLE users.users
    ADD CONSTRAINT users_has_an_address
        CHECK (num_nonnulls(email, encrypted_email) > 0) NOT VALID,
    ADD CONSTRAINT users_has_a_name
        CHECK (num_nonnulls(name, encrypted_name) > 0) NOT VALID;
