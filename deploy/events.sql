CREATE TABLE IF NOT EXISTS public.pipelark_events (
    id bigserial PRIMARY KEY,
    project text NOT NULL,
    event jsonb NOT NULL
);
CREATE INDEX IF NOT EXISTS pipelark_project_events
    ON public.pipelark_events (project, id DESC);
