-- Key/value settings. The API token is never stored here; it lives in the OS credential store.
create table setting (
    key text primary key not null,
    value text not null
) strict;
