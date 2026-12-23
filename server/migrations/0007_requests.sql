-- A book that people asked for. One row for each book: asking again, or asking
-- for the same book as someone else, joins this row or opens it again.
create table request (
    -- Never given twice: a page that is still open may name a removed one.
    id          integer primary key autoincrement,
    asin        text    not null unique,
    title       text    not null,
    author      text    not null default '',
    -- text::key of the title, to find another edition in the library.
    match_key   text    not null,
    duration_ms integer not null default 0,
    language    text    not null default '',
    -- What the catalogue says about the book (Metadata, in JSON). Lists do not
    -- read it.
    metadata    text    not null,
    cover_url   text    not null default '',
    library_id  integer references library (id) on delete set null,
    state       text    not null default 'asked' check (state in (
                    -- An administrator must accept it.
                    'asked',
                    -- Looked for, now or again later: see "next_at".
                    'searching',
                    'downloading',
                    -- Downloaded: checked, then put in the library.
                    'shelving',
                    'done',
                    -- Needs a person: "reason" says why.
                    'stopped',
                    'refused')),
    -- A word that the page turns into a sentence, never a sentence.
    reason      text    not null default '',
    searches    integer not null default 0,
    next_at     integer,
    item_id     integer references item (id) on delete set null,
    created_at  integer not null,
    updated_at  integer not null
) strict;

create index request_by_state on request (state, updated_at, id);
create index request_by_date on request (created_at, id);
create index request_by_match on request (match_key);
create index request_of_item on request (item_id) where item_id is not null;
create index request_of_library on request (library_id);

create table request_person (
    user_id    integer not null references user (id) on delete cascade,
    request_id integer not null references request (id) on delete cascade,
    asked_at   integer not null,
    primary key (user_id, request_id)
) strict, without rowid;

create index request_person_by_date on request_person (user_id, asked_at, request_id);
create index request_person_by_request on request_person (request_id);

-- What was fetched for a request. A request has one that is active at most.
create table download (
    -- As above: a job may still follow one whose request was removed.
    id          integer primary key autoincrement,
    request_id  integer not null references request (id) on delete cascade,
    program     text    not null check (program in ('qbittorrent', 'torbox')),
    -- How the program names it.
    remote_id   text    not null,
    -- The info hash, or what names the release when it is not known.
    release_key text    not null,
    title       text    not null,
    indexer     text    not null default '',
    private     integer not null default 0,
    size        integer not null default 0,
    state       text    not null default 'active'
                check (state in ('active', 'done', 'failed')),
    progress    integer not null default 0,
    -- When it last moved: a download that stands still is given up.
    moved_at    integer not null,
    created_at  integer not null
) strict;

create unique index download_active on download (request_id) where state = 'active';
create index download_by_request on download (request_id, id);
create index download_running on download (state, id) where state = 'active';

-- Releases that proved to be bad for a book. They outlive the request, so that
-- the same dead release is never fetched twice.
create table refused_release (
    asin        text    not null,
    release_key text    not null,
    reason      text    not null,
    created_at  integer not null,
    primary key (asin, release_key)
) strict, without rowid;
