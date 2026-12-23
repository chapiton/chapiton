-- Of a download that leaves: since when its program does not remove it. After a
-- day it is in kept_files, with one more word as the reason: "not_removed". It is
-- still in its program, which may be TorBox too.
alter table download add column stuck_at integer;
