-- Validates `policies_name_not_only_dots`, which
-- 20261205203810_policy_names_not_only_dots.sql added NOT VALID. Postgres
-- has checked every write since, and the table never shipped without the
-- check: both reached `main` in one commit, and they apply in the same run
-- of this module's migrations. So the rows pass, and validating refuses no
-- write that passed before: Postgres only learns that the old rows pass too.
--
-- VALIDATE CONSTRAINT takes SHARE UPDATE EXCLUSIVE, which lets reads and
-- writes go on while it reads the table.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.policies VALIDATE CONSTRAINT policies_name_not_only_dots;
