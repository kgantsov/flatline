-- Make the monitor_checks lookup covering for the percentile query.
--
-- `latency_percentiles` reads `response_time_ms` for every row in the window,
-- and the old index carried only (monitor_id, checked_at). `EXPLAIN QUERY PLAN`
-- showed `SEARCH ... USING INDEX`, meaning SQLite found each row through the
-- index and then fetched it from the table — about 260,000 row lookups for a
-- 90-day window at 30-second checks. Adding `response_time_ms` makes it
-- `USING COVERING INDEX`: the scan is satisfied entirely from the index.
--
-- Replacing rather than adding, because the old key is a prefix of this one —
-- every query that used it can use this. Two indexes would double the write
-- cost for nothing.
--
-- What this does NOT fix: the `ORDER BY response_time_ms` still builds a temp
-- B-tree. An index ordered by latency was measured and the planner ignores it,
-- preferring the selective range scan on `checked_at`. Removing the sort needs
-- a rollup table, not an index.
DROP INDEX IF EXISTS idx_monitor_checks_monitor_checked;

CREATE INDEX idx_monitor_checks_monitor_checked
    ON monitor_checks(monitor_id, checked_at DESC, response_time_ms);
