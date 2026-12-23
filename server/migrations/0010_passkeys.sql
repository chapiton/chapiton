-- From now on an account may have no password: "user.password" is then an empty text, which is the
-- hash of nothing.

-- When whoever uses this device last proved who they are: by signing in, or because they were asked
-- again. The devices of before are asked.
alter table session add column proved_at integer not null default 0;

create table passkey (
    id            integer primary key autoincrement,
    user_id       integer not null references user (id) on delete cascade,
    -- Chosen by the authenticator. A sign-in finds the account with it, and nothing else.
    credential_id blob    not null unique,
    -- SubjectPublicKeyInfo, in DER. This is no secret.
    public_key    blob    not null,
    -- As COSE numbers them: -8, -7 or -257.
    algorithm     integer not null,
    -- The only address where it works, with its port: another program on this machine has another one.
    origin        text    not null,
    -- How the authenticators know the account. All its keys have the same, so that one of them never
    -- shows this account twice.
    handle        blob    not null,
    name          text    not null,
    created_at    integer not null,
    -- Null until it signs in.
    last_used_at  integer
) strict;

create index passkey_by_user on passkey (user_id, id);

-- A backup has none of them: it could hold one that was used since.
create table invitation (
    id         integer primary key autoincrement,
    -- The code itself is never stored.
    code_hash  blob    not null unique,
    created_by integer not null references user (id) on delete cascade,
    -- The account that it opens again, or null for a new person.
    user_id    integer unique references user (id) on delete cascade,
    name       text    not null default '',
    created_at integer not null,
    expires_at integer not null
) strict;

-- Here, so that no code can forget it, and for good: nothing brings back an invitation of an
-- administrator who was one again later. Those that an account made also end when its password is
-- replaced: whoever knew the old one may have made them. A first password replaces nothing. One for
-- an account ends when this account is closed, got a password in another way, or became the one of an
-- administrator: it was made to open less than that.
create trigger invitation_ends after update of password, role, disabled on user begin
    delete from invitation
    where (created_by = new.id and (new.role <> 'admin' or new.disabled <> 0
            or (old.password <> '' and new.password <> old.password)))
        or (user_id = new.id and (new.disabled <> 0 or new.password <> old.password
            or (new.role = 'admin' and old.role <> 'admin')));
end;
