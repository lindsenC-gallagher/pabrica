-- Incident rows were dropped (2026-12-22): keep any old ones as closed personal rows so they still load.
UPDATE rows
SET kind = 'personal',
    state = 'closed',
    data = json_set(data, '$.kind', 'personal', '$.state', 'closed')
WHERE kind = 'incident';
