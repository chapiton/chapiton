-- A book that people asked for. One row for each book: asking again, or asking
-- for the same book as someone else, joins this row or opens it again.
create table request (
    -- Never given twice: a page that is still open may name a removed one.
    id          integer primary key autoincrement,
    asin        text    not null unique,
    title       text    not null,
    author      text    not null default '',
    -- text::key of the title, to find another edition of the same book.
    match_key   text    not null,
    duration_ms integer not null default 0,
    -- What the catalogue says about the book (Metadata, in JSON). Lists do not
    -- read it.
    metadata    text    not null,
    cover_url   text    not null default '',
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
    -- What only an administrator reads about it, in JSON: a path, a program.
    detail      text    not null default 'null',
    -- What the administrator who refused it says to the people who had asked. See
    -- "reads_word" of request_person.
    word        text    not null default '',
    -- When the last search ended, and how many found nothing good.
    looked_at   integer not null default 0,
    searches    integer not null default 0,
    -- How many times in a row a program, or the disk, did not do its part.
    failures    integer not null default 0,
    -- When it goes on. Null if that is now, or if it waits for something else.
    next_at     integer,
    -- The release that was fetched last. It may still prove to be the wrong one
    -- when the request is done.
    release_key text    not null default '',
    item_id     integer references item (id) on delete set null,
    created_at  integer not null,
    updated_at  integer not null,
    -- When it last went on: to another step, or with more of its download. If it
    -- stands still for too long, or if nobody wrote it, an administrator has to
    -- look at it.
    moved_at    integer not null default 0,
    -- Since when nobody wants it any more. It stays for an hour, and nobody sees
    -- it: if it is wanted again, it goes on where it was, without a new search.
    left_at     integer
) strict;

create index request_by_state on request (state, updated_at, id);
create index request_by_date on request (created_at, id);
-- Those that are not over, in the words of the query that finds what waits for an
-- administrator.
create index request_to_do on request (updated_at, id)
    where state not in ('done', 'refused');
create index request_by_match on request (match_key);
create index request_of_item on request (item_id) where item_id is not null;
create index request_left on request (left_at) where left_at is not null;

create table request_person (
    user_id    integer not null references user (id) on delete cascade,
    request_id integer not null references request (id) on delete cascade,
    asked_at   integer not null,
    -- The word of the refusal was written to this person. It may name somebody, so
    -- whoever asks later does not read it.
    reads_word integer not null default 0,
    primary key (user_id, request_id)
) strict, without rowid;

create index request_person_by_date on request_person (user_id, asked_at, request_id);
create index request_person_by_request on request_person (request_id);

-- What each person asked for within the last hour, whatever became of it: it
-- counts in their limit. Else somebody could ask for a book and take it back all
-- the time, and trackers punish the owner of the account for so many searches.
create table recent_ask (
    user_id  integer not null references user (id) on delete cascade,
    asin     text    not null,
    asked_at integer not null,
    primary key (user_id, asin)
) strict, without rowid;

-- What the last search found for a request, the best first. It goes away when
-- the request ends: the link may name the account of a person on a tracker.
create table found_release (
    request_id  integer not null references request (id) on delete cascade,
    release_key text    not null,
    rank        integer not null,
    title       text    not null,
    size        integer not null,
    indexer     text    not null,
    indexer_id  integer not null,
    private     integer not null,
    seeders     integer,
    -- services::Link in JSON. No client, no log and no job ever gets it.
    link        text    not null,
    verdict     text    not null check (verdict in ('good', 'doubtful', 'wrong')),
    -- The words of requests::choose, in JSON.
    reasons     text    not null,
    -- An administrator took this one, whatever its verdict.
    chosen      integer not null default 0,
    -- How many times a program failed on it without saying why.
    failures    integer not null default 0,
    primary key (request_id, release_key)
) strict, without rowid;

create index found_release_by_rank on found_release (request_id, rank);

-- What is fetched for a request. It goes away once nothing remains to be done
-- about it in the program.
create table download (
    -- As above: a job may still follow one whose request was removed.
    id           integer primary key autoincrement,
    request_id   integer references request (id) on delete set null,
    program      text    not null check (program in ('qbittorrent', 'torbox')),
    -- How the program names it. Empty as long as nobody knows.
    remote_id    text    not null default '',
    release_key  text    not null,
    title        text    not null,
    indexer      text    not null default '',
    private      integer not null default 0,
    size         integer not null default 0,
    state        text    not null check (state in (
                     -- The program is being asked. After a crash the same one is
                     -- asked again, and gives the same download.
                     'starting',
                     'active',
                     -- Whole, and for this request.
                     'done',
                     -- Nobody wants it any more, and the program does not know.
                     'leaving')),
    -- An administrator looked at it and said that it is the book.
    trusted      integer not null default 0,
    -- How many times the program was asked before it said yes.
    tries        integer not null default 0,
    -- Of a whole one that leaves: an administrator does not want its files.
    remove_files integer not null default 0,
    -- It was leaving in a backup that was restored. Somebody may have asked for
    -- it again since, so nothing of it is ever removed.
    stays        integer not null default 0,
    progress     integer not null default 0,
    -- Where qBittorrent has its files, as it names this folder itself.
    folder       text    not null default '',
    -- The last answer about it, and the last one that said something new.
    seen_at      integer not null,
    moved_at     integer not null,
    -- Since when the program says that it failed, or that it does not have it.
    doubt_at     integer,
    -- Of one that leaves: since when its program does not remove it.
    stuck_at     integer,
    created_at   integer not null
) strict;

-- A request has one at most. These words are those of the queries that use it.
create unique index download_active on download (request_id)
    where state in ('starting', 'active');
create index download_by_request on download (request_id, id);
create index download_by_remote on download (remote_id);
create index download_followed on download (id) where state in ('active', 'leaving');

-- Releases that proved to be bad for a book. They outlive the request, so that
-- the same dead release is never fetched twice.
create table refused_release (
    asin        text    not null,
    release_key text    not null,
    reason      text    not null,
    created_at  integer not null,
    primary key (asin, release_key)
) strict, without rowid;

-- Files that Chapiton leaves in qBittorrent or in TorBox and never looks at
-- again. An administrator reads this list, then forgets its lines.
create table kept_files (
    -- Never given twice: the line that somebody forgets is the one that they saw.
    id         integer primary key autoincrement,
    title      text    not null,
    -- As qBittorrent names it. For TorBox it is the folder of the server where
    -- its files came, or empty if they are only there.
    folder     text    not null,
    -- A word: "shared" if something else may need them, "unused" for a whole
    -- download that is no book of the library, "not_removed" for one that its
    -- program did not remove. These two are still in the program.
    reason     text    not null,
    created_at integer not null
) strict;
