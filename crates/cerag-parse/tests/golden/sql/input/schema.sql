CREATE TABLE IF NOT EXISTS users (
  id bigint PRIMARY KEY
);
create view active_users as select * from users;
CREATE OR REPLACE FUNCTION touch() RETURNS trigger AS $$ BEGIN RETURN NEW; END $$ LANGUAGE plpgsql;
CREATE INDEX idx_users_id ON users (id);
