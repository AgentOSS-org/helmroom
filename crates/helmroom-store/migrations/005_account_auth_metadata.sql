ALTER TABLE provider_accounts ADD COLUMN auth_method TEXT NOT NULL DEFAULT 'local';
ALTER TABLE provider_accounts ADD COLUMN workspace_ref TEXT NOT NULL DEFAULT '';
