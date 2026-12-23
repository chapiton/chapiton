create table user (
    id         integer primary key autoincrement,
    name       text    not null,
    -- The name without case or accents: "Zoé" and "zoe" are the same account.
    key        text    not null unique,
    password   text    not null,
    role       text    not null check (role in ('admin', 'listener')),
    disabled   integer not null default 0,
    created_at integer not null
) strict;

-- One row for each device that is signed in. The token itself is never stored.
create table session (
    id           integer primary key autoincrement,
    token_hash   blob    not null unique,
    user_id      integer not null references user (id) on delete cascade,
    device       text    not null default '',
    created_at   integer not null,
    last_seen_at integer not null,
    expires_at   integer not null
) strict;

create index session_by_user on session (user_id, last_seen_at);

-- What the administrator chose in the page. Values are in JSON.
create table setting (
    key   text primary key,
    value text not null
) strict, without rowid;
