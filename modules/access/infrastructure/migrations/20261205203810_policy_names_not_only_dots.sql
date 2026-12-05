-- A policy name made only of dots, such as `.` or `..`, is a dot segment in
-- a URL: clients resolve it before they send a request, so no REST route
-- could reach the policy. The domain refuses such names; this refuses them
-- in the table too.
--
-- NOT VALID: new writes are checked at once, and existing rows are left
-- unread, so the table is not scanned under the lock. A later migration
-- validates it.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.policies
    ADD CONSTRAINT policies_name_not_only_dots CHECK (name !~ '^\.+$') NOT VALID;
