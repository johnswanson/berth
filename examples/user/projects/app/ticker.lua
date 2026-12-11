-- Replaces the component "ticker" of the repository's berth.toml, because it
-- has the same name: this one writes the date every ten seconds.

return berth.process_component("ticker", { "sh", "-c", "while true; do date; sleep 10; done" })
