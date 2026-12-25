-- Multiple profiles (accounts) per instance (MCPHUB-1).

CREATE TABLE instance_profiles (
    id                BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    instance_id       BIGINT      NOT NULL REFERENCES instances(id) ON DELETE CASCADE,
    label             TEXT        NOT NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX instance_profiles_instance_label_lower
    ON instance_profiles (instance_id, lower(label));
CREATE INDEX instance_profiles_instance_idx ON instance_profiles (instance_id);

-- Every existing instance gets one default profile.
INSERT INTO instance_profiles (instance_id, label)
SELECT id, 'Default' FROM instances;

ALTER TABLE instances
    ADD COLUMN fallback_profile_id BIGINT REFERENCES instance_profiles(id) ON DELETE SET NULL;

-- Move env values from instances to profiles. Existing ciphertexts remain bound to
-- instance_id (format_version = 1); new writes are bound to profile_id (format_version = 2).
ALTER TABLE instance_env
    ADD COLUMN profile_id BIGINT REFERENCES instance_profiles(id) ON DELETE CASCADE,
    ADD COLUMN format_version SMALLINT NOT NULL DEFAULT 1 CHECK (format_version IN (1, 2));

UPDATE instance_env
SET profile_id = instance_profiles.id
FROM instance_profiles
WHERE instance_profiles.instance_id = instance_env.instance_id;

ALTER TABLE instance_env
    ALTER COLUMN profile_id SET NOT NULL,
    ALTER COLUMN format_version DROP DEFAULT,
    DROP CONSTRAINT instance_env_pkey,
    ADD PRIMARY KEY (profile_id, env_var),
    DROP COLUMN instance_id;

-- Move OAuth connections and reconnect_required from instances to profiles.
ALTER TABLE instance_connections
    ADD COLUMN profile_id BIGINT REFERENCES instance_profiles(id) ON DELETE CASCADE,
    ADD COLUMN reconnect_required BOOLEAN NOT NULL DEFAULT false;

UPDATE instance_connections
SET profile_id = instance_profiles.id
FROM instance_profiles
WHERE instance_profiles.instance_id = instance_connections.instance_id;

UPDATE instance_connections
SET reconnect_required = true
FROM instances
WHERE instances.id = instance_connections.instance_id
  AND instances.needs_attention = 'reconnect_required';

UPDATE instances
SET needs_attention = NULL
WHERE needs_attention = 'reconnect_required';

ALTER TABLE instance_connections
    ALTER COLUMN profile_id SET NOT NULL,
    ADD CONSTRAINT instance_connections_profile_id_key UNIQUE (profile_id),
    DROP COLUMN instance_id;

-- Move in-flight OAuth login attempts from instances to profiles.
ALTER TABLE connection_attempts
    ADD COLUMN profile_id BIGINT REFERENCES instance_profiles(id) ON DELETE CASCADE;

UPDATE connection_attempts
SET profile_id = instance_profiles.id
FROM instance_profiles
WHERE instance_profiles.instance_id = connection_attempts.instance_id;

ALTER TABLE connection_attempts
    ALTER COLUMN profile_id SET NOT NULL,
    ADD CONSTRAINT connection_attempts_profile_id_key UNIQUE (profile_id),
    DROP COLUMN instance_id;
