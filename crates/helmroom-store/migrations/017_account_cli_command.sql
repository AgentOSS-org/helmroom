-- why: allow each connected provider account to specify its own CLI command or wrapper binary
ALTER TABLE provider_accounts ADD COLUMN cli_command TEXT NOT NULL DEFAULT '';
