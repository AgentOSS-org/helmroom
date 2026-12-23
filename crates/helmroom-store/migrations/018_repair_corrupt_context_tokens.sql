UPDATE workers
SET context_tokens = 0
WHERE (provider = 'codex' AND context_tokens > 400000)
   OR context_tokens > 2000000;

UPDATE missions
SET context_tokens = 0
WHERE (captain_provider = 'codex' AND context_tokens > 400000)
   OR context_tokens > 2000000;
