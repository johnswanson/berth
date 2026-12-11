-- A component that is one process: it writes the date to its log every
-- second. `berth logs ticker` prints the log.
--
-- `berth.process_component` returns a table with `name`, `start`, `stop`,
-- and `status`. A file can set more fields on the table before it returns
-- it, such as `after` or `on_by_default`.

return berth.process_component("ticker", { "sh", "-c", "while true; do date; sleep 1; done" })
