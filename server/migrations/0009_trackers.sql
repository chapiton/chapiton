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

-- The sites that have a torrent, or had it when somebody looked. A private one may be
-- on several of them, and each must allow that TorBox gets it. It belongs to no
-- request: the account of the owner is still there once the book is.
create table torrent_site (
    info_hash  text    not null,
    -- As Prowlarr had them then: requests::sites finds the site of today.
    indexer_id integer not null,
    indexer    text    not null,
    -- Once it was private there, it stays so.
    private    integer not null,
    primary key (info_hash, indexer_id, indexer)
) strict, without rowid;

-- Some of these keys are not info hashes. They have the number of their site in
-- them, and are never those of another torrent.
insert into torrent_site
select release_key, indexer_id, indexer, max(private) from found_release group by 1, 2, 3;
