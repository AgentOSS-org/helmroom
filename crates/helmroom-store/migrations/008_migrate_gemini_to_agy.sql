DELETE FROM provider_accounts
WHERE provider = 'gemini'
  AND id NOT IN (
    SELECT p2.id
    FROM provider_accounts p2
    WHERE p2.provider = 'gemini'
      AND p2.workspace_id = provider_accounts.workspace_id
    ORDER BY p2.updated_at DESC, p2.created_at DESC, p2.id DESC
    LIMIT 1
  );

UPDATE provider_accounts
SET auth_method = 'agy_cli',
    config_dir = '',
    env_var_name = '',
    workspace_ref = '',
    secret_value = '',
    status_note = 'Connected via Antigravity CLI (agy)'
WHERE provider = 'gemini';

UPDATE missions
SET captain_session_id = NULL,
    captain_model = CASE
      WHEN captain_model LIKE 'gemini-2.5-%' OR captain_model = '' THEN 'gemini-4-neon'
      ELSE captain_model
    END
WHERE captain_provider = 'gemini';

UPDATE workers
SET session_id = NULL,
    model = CASE
      WHEN model LIKE 'gemini-2.5-%' OR model = '' THEN 'gemini-4-neon'
      ELSE model
    END
WHERE provider = 'gemini';

UPDATE workspace_settings
SET default_model = 'gemini-4-neon'
WHERE default_provider = 'gemini'
  AND (default_model LIKE 'gemini-2.5-%' OR default_model = '');
