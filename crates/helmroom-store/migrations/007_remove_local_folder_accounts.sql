DELETE FROM provider_accounts
WHERE auth_method = 'local'
   OR id IN (
       'acc-claude-1',
       'acc-codex-1',
       'acc-gemini-1',
       'acc-opencode-1',
       'acc-opencodego-1',
       'acc-openrouter-1'
   )
   OR config_dir IN (
       '~/.claude',
       '~/.codex',
       '~/.gemini',
       '~/.config/opencode',
       '~/.pi/agent'
   );
