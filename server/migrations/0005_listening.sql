-- One position for each user and book: the key makes a second one impossible.
create table progress (
    user_id     integer not null references user (id) on delete cascade,
    item_id     integer not null references item (id) on delete cascade,
    position_ms integer not null,
    -- When the person was at this position, by the clock of the device. A phone
    -- that was offline may send an older position after a newer one.
    listened_at integer not null,
    started_at  integer not null,
    finished_at integer,
    -- Taken off the home page by the user. Listening again brings it back.
    hidden      integer not null default 0,
    primary key (user_id, item_id)
) strict, without rowid;

create index progress_current on progress (user_id, listened_at, item_id)
    where finished_at is null and hidden = 0;
create index progress_finished on progress (user_id, finished_at, item_id)
    where finished_at is not null;
create index progress_by_item on progress (item_id);

-- What was listened to, one row for each sitting: for the statistics, and to
-- return to where a person was before a wrong tap.
create table listening (
    id          integer primary key,
    user_id     integer not null references user (id) on delete cascade,
    item_id     integer not null references item (id) on delete cascade,
    device      text    not null default '',
    started_at  integer not null,
    updated_at  integer not null,
    from_ms     integer not null,
    to_ms       integer not null,
    listened_ms integer not null default 0
) strict;

create index listening_by_user on listening (user_id, updated_at, id);
create index listening_by_item on listening (user_id, item_id, updated_at);
-- Removing a book must not read everything that everyone listened to.
create index listening_of_item on listening (item_id);

create table bookmark (
    id          integer primary key autoincrement,
    user_id     integer not null references user (id) on delete cascade,
    item_id     integer not null references item (id) on delete cascade,
    position_ms integer not null,
    note        text    not null default '',
    created_at  integer not null,
    unique (user_id, item_id, position_ms)
) strict;

create index bookmark_of_item on bookmark (item_id);

-- Lists that people make themselves.
create table list (
    id         integer primary key autoincrement,
    user_id    integer not null references user (id) on delete cascade,
    name       text    not null,
    -- Everyone sees a shared list. Only its owner changes it.
    shared     integer not null default 0,
    books      integer not null default 0,
    created_at integer not null,
    updated_at integer not null
) strict;

create index list_by_user on list (user_id, name, id);
create index list_shared on list (name, id) where shared = 1;

create table list_item (
    list_id  integer not null references list (id) on delete cascade,
    position integer not null,
    item_id  integer not null references item (id) on delete cascade,
    primary key (list_id, position),
    unique (list_id, item_id)
) strict, without rowid;

create index list_item_by_item on list_item (item_id);

create trigger list_gains_book after insert on list_item begin
    update list set books = books + 1 where id = new.list_id;
end;
create trigger list_loses_book after delete on list_item begin
    update list set books = books - 1 where id = old.list_id;
end;
