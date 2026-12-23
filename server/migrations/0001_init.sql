-- Lists read "item" only. Everything heavy (descriptions, later the files and
-- the chapters) lives in its own table, so that listing a library never has to
-- walk over it.
--
-- "autoincrement": the number of a removed row is never given again. A phone
-- that was offline, a page that stayed open or a scan that runs may still use
-- it, and would change what came after. Every table whose numbers can be used
-- to change or to play something has it.
create table library (
    id         integer primary key autoincrement,
    name       text    not null,
    created_at integer not null
) strict;

create table item (
    id          integer primary key autoincrement,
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
