alter table library add column scanned_at integer;

create table library_folder (
    id         integer primary key autoincrement,
    library_id integer not null references library (id) on delete cascade,
    path       text    not null unique
) strict;

-- Removing a folder from a library must not erase what people listened to, so
-- its books stay, marked as missing.
alter table item add column folder_id integer references library_folder (id) on delete set null;
-- The folder of the book, or its only file, relative to the library folder.
alter table item add column path text not null default '';
-- Names, sizes and dates of its files: equal means that nothing has changed.
alter table item add column fingerprint blob;
-- When its files disappeared. The book, its positions and its page remain.
alter table item add column missing_at integer;
alter table item add column subtitle text not null default '';
-- 0 without a cover. The number changes with the picture, so that a browser can
-- keep the picture of one number for ever.
alter table item add column cover integer not null default 0;
-- The main colour of the cover, as #rrggbb.
alter table item add column color text not null default '';
alter table item add column asin text;
alter table item add column isbn text;
-- The title reduced to its words (text::key), to know what is already there.
alter table item add column match_key text not null default '';
alter table item add column updated_at integer not null default 0;

create unique index item_by_path on item (folder_id, path);
create index item_by_asin on item (asin) where asin is not null;
create index item_by_match on item (match_key);

alter table item_detail add column publisher text not null default '';
alter table item_detail add column year integer;
alter table item_detail add column language text not null default '';
alter table item_detail add column genres text not null default '[]';
-- The fields that a person corrected. A scan leaves them alone.
alter table item_detail add column edited text not null default '[]';

-- Someone who writes and also narrates has two rows, one for each role: a list
-- of authors is then one walk over an index.
create table person (
    id         integer primary key,
    library_id integer not null references library (id) on delete cascade,
    role       text    not null check (role in ('author', 'narrator')),
    name       text    not null,
    key        text    not null,
    sort_name  text    not null,
    books      integer not null default 0,
    -- Same rule as item.cover.
    photo      integer not null default 0,
    unique (library_id, role, key)
) strict;

create index person_by_name on person (library_id, role, sort_name, id);

-- "sort_title" is copied from the item: the books of a person are then in
-- order inside the index.
create table item_person (
    person_id  integer not null references person (id) on delete cascade,
    sort_title text    not null,
    item_id    integer not null references item (id) on delete cascade,
    -- The order in which the book names them.
    position   integer not null,
    primary key (person_id, sort_title, item_id)
) strict, without rowid;

create index item_person_by_item on item_person (item_id, position);

create table series (
    id         integer primary key,
    library_id integer not null references library (id) on delete cascade,
    name       text    not null,
    key        text    not null,
    sort_name  text    not null,
    books      integer not null default 0,
    unique (library_id, key)
) strict;

create index series_by_name on series (library_id, sort_name, id);

create table item_series (
    series_id  integer not null references series (id) on delete cascade,
    -- 1e9 for a book without a number, which comes last.
    number     real    not null,
    sort_title text    not null,
    item_id    integer not null references item (id) on delete cascade,
    -- The number as the book writes it, such as "2.5". Empty without a number.
    label      text    not null default '',
    primary key (series_id, number, sort_title, item_id)
) strict, without rowid;

create index item_series_by_item on item_series (item_id);

create trigger person_gains_book after insert on item_person begin
    update person set books = books + 1 where id = new.person_id;
end;
create trigger person_loses_book after delete on item_person begin
    update person set books = books - 1 where id = old.person_id;
end;
create trigger series_gains_book after insert on item_series begin
    update series set books = books + 1 where id = new.series_id;
end;
create trigger series_loses_book after delete on item_series begin
    update series set books = books - 1 where id = old.series_id;
end;

-- Audio files, in the order of listening.
create table file (
    id          integer primary key autoincrement,
    item_id     integer not null references item (id) on delete cascade,
    position    integer not null,
    -- Relative to the library folder, like item.path.
    path        text    not null,
    size        integer not null,
    modified_at integer not null,
    -- Where the file starts in the book.
    start_ms    integer not null,
    duration_ms integer not null,
    mime        text    not null,
    codec       text    not null default '',
    bitrate     integer not null default 0,
    channels    integer not null default 0,
    sample_rate integer not null default 0,
    title       text    not null default ''
) strict;

create index file_by_item on file (item_id, position);

-- A chapter ends where the next one starts, and the last one with the book:
-- chapters that leave a part of the book out cannot be stored.
create table chapter (
    item_id  integer not null references item (id) on delete cascade,
    start_ms integer not null,
    title    text    not null,
    primary key (item_id, start_ms)
) strict, without rowid;

-- The words are already without case and accents (text::fold).
create virtual table item_search using fts5 (
    title, subtitle, authors, narrators, series,
    content = '', contentless_delete = 1, prefix = '2 3',
    tokenize = 'unicode61 remove_diacritics 0'
);

create trigger item_leaves_search after delete on item begin
    delete from item_search where rowid = old.id;
end;
