CREATE TABLE IF NOT EXISTS pipelark_terminal_events
(
    event_id FixedString(64),
    payload String
)
ENGINE = ReplacingMergeTree
ORDER BY event_id
SETTINGS non_replicated_deduplication_window = 1024;
