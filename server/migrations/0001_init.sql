-- Lists read "item" only. Everything heavy (descriptions, later the files and
-- the chapters) lives in its own table, so that listing a library never has to
-- walk over it.
create table library (
    id         integer primary key,
    name       text    not null,
    created_at integer not null
) strict;

create table item (
    id          integer primary key,
    library_id  integer not null references library (id) on delete cascade,
    title       text    not null,
    sort_title  text    not null,
    author      text    not null default '',
    duration_ms integer not null default 0,
    size        integer not null default 0,
    added_at    integer not null
) strict;

create index item_by_title on item (library_id, sort_title, id);

create table item_detail (
    item_id     integer primary key references item (id) on delete cascade,
    description text not null default ''
) strict;
