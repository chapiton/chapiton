-- Work that goes on without a client. It survives a restart.
create table job (
    id          integer primary key autoincrement,
    kind        text    not null,
    -- What it works on. See the index below.
    key         text    not null default '',
    payload     text    not null default 'null',
    state       text    not null default 'queued'
                check (state in ('queued', 'running', 'done', 'failed')),
    attempts    integer not null default 0,
    run_at      integer not null,
    created_at  integer not null,
    started_at  integer,
    finished_at integer,
    -- From 0 to 1000, when the work can tell.
    progress    integer not null default 0,
    -- Why the last attempt failed, in words for the administrator.
    error       text    not null default ''
) strict;

-- Asking twice for the same waiting work is asking once.
create unique index job_waiting on job (kind, key) where state = 'queued';
create index job_next on job (run_at, id) where state = 'queued';
create index job_by_state on job (state, finished_at, id);
