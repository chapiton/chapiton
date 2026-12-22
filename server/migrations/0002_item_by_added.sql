-- The home page shows the last books added.
create index item_by_added on item (library_id, added_at, id);
