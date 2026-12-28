-- why: adds MicroVM agent sandboxes: profiles an administrator configures, the VMs started from them, and which profile a project, Captain or crewmate runs in
CREATE TABLE IF NOT EXISTS sandbox_profiles (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  name TEXT NOT NULL,
  kind TEXT NOT NULL,
  endpoint_url TEXT NOT NULL DEFAULT '',
  auth_env_var TEXT NOT NULL DEFAULT '',
  cli_command TEXT NOT NULL DEFAULT '',
  -- AEAD ciphertext of the provider credential; the key is kept outside this database
  secret_sealed BLOB,
  default_image TEXT NOT NULL DEFAULT '',
  default_vcpu INTEGER,
  default_memory_mib INTEGER,
  default_disk_gib INTEGER,
  idle_pause_secs INTEGER,
  ttl_secs INTEGER,
  topology TEXT NOT NULL DEFAULT 'shared_captain',
  network_isolated INTEGER NOT NULL DEFAULT 0,
  callback_url TEXT NOT NULL DEFAULT '',
  extra_config_json TEXT NOT NULL DEFAULT '',
  enabled INTEGER NOT NULL DEFAULT 1,
  is_default INTEGER NOT NULL DEFAULT 0,
  -- what a custom_cli driver reported it can do; NULL means the fixed matrix of the kind applies
  capabilities_json TEXT,
  last_probe_ok INTEGER,
  last_probe_detail TEXT NOT NULL DEFAULT '',
  last_probed_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sandbox_profiles_workspace
  ON sandbox_profiles (workspace_id, created_at);

CREATE TABLE IF NOT EXISTS sandbox_instances (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  profile_id TEXT NOT NULL REFERENCES sandbox_profiles(id),
  mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
  worker_id TEXT REFERENCES workers(id) ON DELETE CASCADE,
  provider_kind TEXT NOT NULL,
  provider_vm_id TEXT NOT NULL,
  provider_vm_name TEXT NOT NULL DEFAULT '',
  state TEXT NOT NULL,
  preview_url TEXT,
  vcpu INTEGER,
  memory_mib INTEGER,
  disk_gib INTEGER,
  last_error TEXT,
  last_active_at INTEGER,
  -- the sandbox this one was copied from; kept as plain text so it outlives its source
  forked_from TEXT,
  -- 1 for a copy made on request that no agent runs in
  detached INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sandbox_instances_owner
  ON sandbox_instances (workspace_id, mission_id, worker_id);
CREATE INDEX IF NOT EXISTS idx_sandbox_instances_profile
  ON sandbox_instances (profile_id);
-- one VM per owner and profile: two turns that start together must not each create one
CREATE UNIQUE INDEX IF NOT EXISTS idx_sandbox_instances_one_per_owner
  ON sandbox_instances (workspace_id, profile_id, mission_id, COALESCE(worker_id, ''))
  WHERE detached = 0;

ALTER TABLE projects ADD COLUMN sandbox_profile_id TEXT REFERENCES sandbox_profiles(id);
ALTER TABLE missions ADD COLUMN sandbox_profile_id TEXT REFERENCES sandbox_profiles(id);
ALTER TABLE workers ADD COLUMN sandbox_profile_id TEXT REFERENCES sandbox_profiles(id);
