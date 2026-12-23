DELETE FROM provider_accounts
WHERE id IN (
    'acc-claude-1',
    'acc-codex-1',
    'acc-gemini-1',
    'acc-opencode-1',
    'acc-opencodego-1',
    'acc-openrouter-1'
)
AND secret_value = ''
AND five_hour_left_pct IS NULL
AND weekly_left_pct IS NULL
AND credit_balance_micros IS NULL
AND status_note IN ('Not read yet', 'Not signed in locally');
