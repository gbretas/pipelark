CREATE TABLE IF NOT EXISTS public.pipelark_events (
    id bigserial PRIMARY KEY,
    project text NOT NULL,
    event jsonb NOT NULL
);
CREATE INDEX IF NOT EXISTS pipelark_project_events
    ON public.pipelark_events (project, id DESC);
-- On a database with history, build these two first as docs/history.md describes.
-- A plain CREATE INDEX blocks run records until it finishes.
CREATE INDEX IF NOT EXISTS pipelark_pipeline_events
    ON public.pipelark_events (project, (event->>'pipeline'), id DESC);
CREATE INDEX IF NOT EXISTS pipelark_scheduled_events
    ON public.pipelark_events (project, ((event->>'scheduled_minute')::bigint));
