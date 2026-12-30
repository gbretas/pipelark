-- Apply after events.sql as the history owner.
BEGIN;
CREATE TABLE IF NOT EXISTS public.pipelark_export_projects (
    project text PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS public.pipelark_terminal_outbox (
    id bigint PRIMARY KEY,
    project text NOT NULL,
    event jsonb NOT NULL,
    queued_at timestamptz NOT NULL DEFAULT now()
);

CREATE OR REPLACE FUNCTION public.pipelark_enqueue_terminal()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM public.pipelark_export_projects WHERE project = NEW.project) THEN
        INSERT INTO public.pipelark_terminal_outbox (id, project, event)
        VALUES (NEW.id, NEW.project, NEW.event);
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION public.pipelark_enqueue_terminal() FROM PUBLIC;
CREATE OR REPLACE TRIGGER pipelark_terminal_export
AFTER INSERT ON public.pipelark_events
FOR EACH ROW WHEN (NEW.event->>'state' IN ('completed', 'failed', 'cancelled'))
EXECUTE FUNCTION public.pipelark_enqueue_terminal();
COMMIT;
