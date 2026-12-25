-- A user's OAuth connection to a remote server (SECRETS.md).
CREATE TABLE instance_connections (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    instance_id       BIGINT      NOT NULL UNIQUE REFERENCES instances(id) ON DELETE CASCADE,
    server_url        TEXT        NOT NULL,          -- the URL these tokens are for
    issuer            TEXT        NOT NULL,
    sealed            BYTEA       NOT NULL,          -- nonce || ct || tag, AAD = connection/v1 || id || user_id
    expires_at        TIMESTAMPTZ,                   -- of the access token; NULL if the service didn't say
    connected_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- A login in progress, from Connect to the callback. Works once.
CREATE TABLE connection_attempts (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    state_hash        BYTEA       NOT NULL UNIQUE,
    user_id           BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    instance_id       BIGINT      NOT NULL UNIQUE REFERENCES instances(id) ON DELETE CASCADE,
    server_url        TEXT        NOT NULL,
    issuer            TEXT        NOT NULL,
    sealed            BYTEA       NOT NULL,          -- nonce || ct || tag, AAD = connection-attempt/v1 || id || user_id
    expires_at        TIMESTAMPTZ NOT NULL
);
CREATE INDEX connection_attempts_user_idx ON connection_attempts (user_id);
