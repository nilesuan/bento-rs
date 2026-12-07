-- Records of changes are never edited or removed (ADR 0046). No code
-- updates, deletes or truncates them (ADR 0041), and from here on the
-- database refuses to as well. Only DDL gets past it, by the table's
-- owner, which is the server's login, or a superuser, who can change
-- anything. The server runs DDL only in its migrations.
--
-- A statement trigger, so that an attempt is refused even when it would
-- match no row, and TRUNCATE with it.

SET LOCAL lock_timeout = '5s';

CREATE FUNCTION identity.refuse_change_edits() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'identity.changes is append-only: % is refused (ADR 0046)', TG_OP;
END;
$$;

CREATE TRIGGER changes_refuse_edits
    BEFORE UPDATE OR DELETE OR TRUNCATE ON identity.changes
    FOR EACH STATEMENT EXECUTE FUNCTION identity.refuse_change_edits();

-- A session whose session_replication_role is replica, which a superuser
-- may set, skips every trigger but those enabled ALWAYS.
ALTER TABLE identity.changes ENABLE ALWAYS TRIGGER changes_refuse_edits;
