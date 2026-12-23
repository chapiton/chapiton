-- A site said "too many", or refused the account of the owner. It is the account
-- that is limited and not one book: nothing is asked of this site until then. The
-- row goes away with the next torrent that the site gives.
create table tracker_pause (
    -- As Prowlarr numbers it. The site that has this number in another Prowlarr may
    -- wait without a reason, but never for more than a day.
    indexer_id integer primary key,
    -- services::Problem: "busy" or "refused".
    problem    text    not null,
    -- How many times in a row. Each pause is longer than the one before.
    refusals   integer not null,
    until      integer not null
) strict;

-- The info hash of its torrent: what its site said, or the one of the torrent
-- that came. Null if nobody knows. What is read on the disk later must have it.
alter table found_release add column info_hash text;
-- How many times its site said "too many", or refused the account, when it was
-- asked for this very one. After a pause the others ask first.
alter table found_release add column limits integer not null default 0;

-- The sites that have a release now, or had it in a search of this request. A
-- private torrent may be on several of them, and each one must allow that TorBox
-- gets it.
create table release_site (
    -- As in found_release. Also the info hashes of the torrent, once it was read:
    -- another site may have it under another key.
    release_key text    not null,
    request_id  integer not null references request (id) on delete cascade,
    indexer_id  integer not null,
    indexer     text    not null,
    -- Once it was private there, it stays so.
    private     integer not null,
    primary key (release_key, request_id, indexer_id, indexer)
) strict, without rowid;

create index release_site_by_request on release_site (request_id);

insert into release_site
select release_key, request_id, indexer_id, indexer, private from found_release;
