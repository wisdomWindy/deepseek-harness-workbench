CREATE TABLE IF NOT EXISTS scenes (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, template TEXT NOT NULL, session_id TEXT NOT NULL UNIQUE,
  identity TEXT NOT NULL, identity_rev INTEGER NOT NULL DEFAULT 1, layout TEXT NOT NULL, layout_rev INTEGER NOT NULL DEFAULT 1,
  previous_layout TEXT, root TEXT, preview_url TEXT, draft TEXT NOT NULL DEFAULT '', handoff TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY, scene_id TEXT NOT NULL REFERENCES scenes(id), archived INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS scene_lifecycle (
  scene_id TEXT PRIMARY KEY REFERENCES scenes(id) ON DELETE CASCADE,
  position INTEGER NOT NULL, archived INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS scene_cloud_access (
  scene_id TEXT PRIMARY KEY REFERENCES scenes(id) ON DELETE CASCADE,
  enabled INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS scene_desktop_access (
  scene_id TEXT PRIMARY KEY REFERENCES scenes(id) ON DELETE CASCADE,
  enabled INTEGER NOT NULL CHECK(enabled IN (0,1))
);
CREATE TABLE IF NOT EXISTS runtime_loading (
  id INTEGER PRIMARY KEY CHECK(id=1), state TEXT NOT NULL, checked_at TEXT NOT NULL,
  tools TEXT NOT NULL DEFAULT '[]'
);
CREATE TABLE IF NOT EXISTS local_model_settings (
  id INTEGER PRIMARY KEY CHECK(id=1), port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535)
);
CREATE TABLE IF NOT EXISTS runtime_component_checks (
  component TEXT NOT NULL, phase TEXT NOT NULL, outcome TEXT NOT NULL,
  issue TEXT, checked_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY(component,phase)
);
CREATE TABLE IF NOT EXISTS scene_initialization (
  id INTEGER PRIMARY KEY CHECK(id=1)
);
CREATE TABLE IF NOT EXISTS scene_cleanup (
  path TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS scene_handoffs (
  scene_id TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL, session_id TEXT NOT NULL, body TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
  PRIMARY KEY(scene_id,revision)
);
CREATE TABLE IF NOT EXISTS session_rotation_drafts (
  scene_id TEXT PRIMARY KEY REFERENCES scenes(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  revision TEXT NOT NULL, body TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS scene_handoff_initial AFTER INSERT ON scenes
WHEN NEW.handoff <> '' BEGIN
  INSERT INTO scene_handoffs(scene_id,revision,session_id,body) VALUES(NEW.id,1,NEW.session_id,NEW.handoff);
END;
CREATE TRIGGER IF NOT EXISTS scene_handoff_update AFTER UPDATE OF handoff ON scenes
WHEN NEW.handoff <> OLD.handoff BEGIN
  INSERT OR IGNORE INTO scene_handoffs(scene_id,revision,session_id,body)
    SELECT OLD.id,1,OLD.session_id,OLD.handoff WHERE OLD.handoff<>'';
  INSERT INTO scene_handoffs(scene_id,revision,session_id,body)
    SELECT NEW.id,coalesce(max(revision),0)+1,NEW.session_id,NEW.handoff FROM scene_handoffs WHERE scene_id=NEW.id;
END;
CREATE TABLE IF NOT EXISTS turns (
  id TEXT PRIMARY KEY, scene_id TEXT NOT NULL REFERENCES scenes(id), session_id TEXT NOT NULL REFERENCES sessions(id),
  prompt TEXT NOT NULL, reply TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'running', error TEXT,
  activity TEXT NOT NULL DEFAULT '[]', identity_rev INTEGER NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX IF NOT EXISTS turns_session ON turns(session_id);
CREATE TABLE IF NOT EXISTS task_stream_events (
  task_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  sequence INTEGER NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('delta','tool')),
  text TEXT NOT NULL, offset INTEGER NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY(task_id,sequence)
);
CREATE TABLE IF NOT EXISTS delivery_handoff_drafts (
  task_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  body TEXT NOT NULL,
  published_revision INTEGER,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS task_plan_revisions (
  task_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  message_id TEXT NOT NULL UNIQUE REFERENCES turns(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL, created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY(task_id,revision)
);
CREATE TABLE IF NOT EXISTS task_initial_file_plans (
  task_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  file_plan TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS task_plan_read_files (
  message_id TEXT NOT NULL REFERENCES task_plan_revisions(message_id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  PRIMARY KEY(message_id,path)
);
CREATE TABLE IF NOT EXISTS task_attempts (
  attempt_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  root_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  parent_id TEXT UNIQUE REFERENCES turns(id) ON DELETE CASCADE,
  ordinal INTEGER NOT NULL, UNIQUE(root_id,ordinal)
);
CREATE TABLE IF NOT EXISTS task_tool_steps (
  attempt_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  ordinal INTEGER NOT NULL, tool TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'running',
  may_write INTEGER NOT NULL, summary TEXT, patch_id TEXT, artifact TEXT,
  PRIMARY KEY(attempt_id,ordinal)
);
CREATE TABLE IF NOT EXISTS task_metrics (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  model TEXT NOT NULL, requests INTEGER NOT NULL DEFAULT 0, tools INTEGER NOT NULL DEFAULT 0,
  input_tokens INTEGER, output_tokens INTEGER
);
CREATE TABLE IF NOT EXISTS task_limits (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  model_calls INTEGER, tokens INTEGER
);
CREATE TABLE IF NOT EXISTS task_cost_estimates (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  off_peak_nano_usd INTEGER NOT NULL,
  rate_date TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS task_contracts (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  goal TEXT NOT NULL, deliverables TEXT NOT NULL, criteria TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS task_outbound_scope (
  task_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  include_history INTEGER NOT NULL, allow_tool_results INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS task_completed_writes (
  task_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  operation TEXT NOT NULL,
  patch_id TEXT,
  PRIMARY KEY(task_id,operation)
);
CREATE TABLE IF NOT EXISTS task_checkpoint_resumes (
  task_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS task_file_reviews (
  task_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  path TEXT NOT NULL, baseline TEXT NOT NULL,
  PRIMARY KEY(task_id,path)
);
CREATE TABLE IF NOT EXISTS global_rule_revisions (
  revision INTEGER PRIMARY KEY, body TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS task_rule_snapshots (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  revision INTEGER REFERENCES global_rule_revisions(revision)
);
CREATE TABLE IF NOT EXISTS memory_exclusions (
  scene_id TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE,
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  PRIMARY KEY(scene_id,memory_id)
);
CREATE TABLE IF NOT EXISTS queued_tasks (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  payload TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS composer_attachments (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  turn_id TEXT REFERENCES turns(id) ON DELETE CASCADE, name TEXT NOT NULL, mime TEXT NOT NULL,
  bytes INTEGER NOT NULL, content BLOB, position INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS composer_attachments_session ON composer_attachments(session_id,turn_id,position);
CREATE TABLE IF NOT EXISTS conversation_preferences (
  session_id TEXT PRIMARY KEY REFERENCES sessions(id), permission TEXT NOT NULL DEFAULT 'workspace-write',
  model TEXT NOT NULL DEFAULT 'deepseek-flash', effort TEXT NOT NULL DEFAULT 'high',
  goal TEXT NOT NULL DEFAULT '', plan INTEGER NOT NULL DEFAULT 0,
  summary TEXT NOT NULL DEFAULT '', compact_turns INTEGER NOT NULL DEFAULT 0, compact_through TEXT, usage TEXT,
  agent_preset TEXT NOT NULL DEFAULT 'standard'
);
CREATE TABLE IF NOT EXISTS custom_agent_presets (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, instructions TEXT NOT NULL, tools TEXT NOT NULL,
  UNIQUE(name,instructions,tools)
);
CREATE TABLE IF NOT EXISTS conversation_feedback (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id),
  body TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY, scene_id TEXT NOT NULL REFERENCES scenes(id), name TEXT NOT NULL,
  root TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0, UNIQUE(scene_id,root)
);
CREATE TABLE IF NOT EXISTS revoked_project_directories (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS project_presentation (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  runtime_kind TEXT CHECK (runtime_kind IN ('web','desktop')),
  runtime_target TEXT,
  release_url TEXT,
  CHECK ((runtime_kind IS NULL) = (runtime_target IS NULL))
);
CREATE TABLE IF NOT EXISTS task_project_scopes (
  task_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  root TEXT,
  revoked INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS memories (
  id TEXT PRIMARY KEY, scene_id TEXT REFERENCES scenes(id), scope TEXT NOT NULL, title TEXT NOT NULL,
  body TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1, enabled INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS memory_versions (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, revision INTEGER NOT NULL, body TEXT NOT NULL,
  PRIMARY KEY(memory_id, revision)
);
CREATE TABLE IF NOT EXISTS memory_file_migration (
  id INTEGER PRIMARY KEY CHECK(id=1)
);
CREATE TABLE IF NOT EXISTS memory_metadata (
  memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
  owner_scene_id TEXT REFERENCES scenes(id) ON DELETE SET NULL,
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  source TEXT NOT NULL DEFAULT '用户录入',
  review_date TEXT, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
  last_recalled_at TEXT, archived INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS memory_grants (
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  scene_id TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE,
  PRIMARY KEY(memory_id,scene_id)
);
CREATE TABLE IF NOT EXISTS task_memory_revisions (
  turn_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL, title TEXT NOT NULL, scope TEXT NOT NULL, source TEXT,
  PRIMARY KEY(turn_id,memory_id)
);
CREATE TABLE IF NOT EXISTS candidates (
  id TEXT PRIMARY KEY, scene_id TEXT NOT NULL REFERENCES scenes(id), memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
  base_rev INTEGER NOT NULL, before TEXT NOT NULL, body TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'draft'
);
CREATE TABLE IF NOT EXISTS candidate_context (
  candidate_id TEXT PRIMARY KEY REFERENCES candidates(id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK(kind IN ('project','memory','preference')),
  task_id TEXT REFERENCES turns(id) ON DELETE CASCADE, patch_id TEXT,
  conditions TEXT NOT NULL DEFAULT '', benefit TEXT NOT NULL DEFAULT ''
);
CREATE TRIGGER IF NOT EXISTS candidate_source_removed BEFORE DELETE ON turns BEGIN
  DELETE FROM model_replays WHERE candidate_id IN (SELECT candidate_id FROM candidate_context WHERE task_id=OLD.id);
  DELETE FROM candidates WHERE id IN (SELECT candidate_id FROM candidate_context WHERE task_id=OLD.id);
END;
CREATE TABLE IF NOT EXISTS patches (
  id TEXT PRIMARY KEY, scene_id TEXT NOT NULL REFERENCES scenes(id), task_id TEXT NOT NULL REFERENCES turns(id),
  root TEXT NOT NULL, path TEXT NOT NULL, baseline TEXT NOT NULL, before TEXT NOT NULL, body TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'pending'
);
CREATE TABLE IF NOT EXISTS audit (
  scene_id TEXT REFERENCES scenes(id), action TEXT NOT NULL, detail TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS dispatches (
  id TEXT PRIMARY KEY, sender TEXT NOT NULL REFERENCES scenes(id), receiver TEXT NOT NULL REFERENCES scenes(id),
  goal TEXT NOT NULL, criteria TEXT NOT NULL, materials TEXT NOT NULL, deadline TEXT NOT NULL, budget TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending', receipt TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS dispatch_transfers (
  dispatch_id TEXT PRIMARY KEY REFERENCES dispatches(id) ON DELETE CASCADE,
  original_id TEXT NOT NULL UNIQUE REFERENCES dispatches(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS dispatch_followups (
  dispatch_id TEXT PRIMARY KEY REFERENCES dispatches(id) ON DELETE CASCADE,
  body TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS dispatch_runs (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
  dispatch_id TEXT NOT NULL REFERENCES dispatches(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS dispatch_materials (
  dispatch_id TEXT NOT NULL REFERENCES dispatches(id) ON DELETE CASCADE,
  name TEXT NOT NULL, body TEXT NOT NULL, root TEXT NOT NULL,
  consumed INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(dispatch_id,name)
);
CREATE TABLE IF NOT EXISTS scene_replay_cases (
  scene_id TEXT PRIMARY KEY REFERENCES scenes(id) ON DELETE CASCADE,
  body TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS scene_announcements (
  id TEXT PRIMARY KEY, sender TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE,
  receiver TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE, body TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS artifacts (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES turns(id), scene_id TEXT NOT NULL REFERENCES scenes(id),
  name TEXT NOT NULL, body TEXT NOT NULL, digest TEXT NOT NULL, UNIQUE(task_id,name)
);
CREATE TABLE IF NOT EXISTS deliveries (
  task_id TEXT PRIMARY KEY REFERENCES turns(id), scene_id TEXT NOT NULL REFERENCES scenes(id),
  evidence TEXT NOT NULL, accepted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS delivery_reviews (
  task_id TEXT PRIMARY KEY REFERENCES deliveries(task_id) ON DELETE CASCADE,
  checklist TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS candidate_evidence (
  candidate_id TEXT PRIMARY KEY REFERENCES candidates(id) ON DELETE CASCADE,
  task_id TEXT NOT NULL REFERENCES deliveries(task_id), created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS evolution_settings (
  scene_id TEXT PRIMARY KEY REFERENCES scenes(id), memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS candidate_replays (
  candidate_id TEXT PRIMARY KEY REFERENCES candidates(id) ON DELETE CASCADE, digest TEXT NOT NULL, report TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS model_replays (
  scene_id TEXT NOT NULL REFERENCES scenes(id), candidate_id TEXT NOT NULL, digest TEXT NOT NULL, report TEXT NOT NULL,
  PRIMARY KEY(scene_id,candidate_id)
);
CREATE TABLE IF NOT EXISTS managed_skills (
  id TEXT PRIMARY KEY, scene_id TEXT REFERENCES scenes(id), name TEXT NOT NULL,
  revision INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS skill_directories (
  path TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS enabled_bundled_skills (
  scene_id TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE,
  skill_id TEXT NOT NULL,
  PRIMARY KEY(scene_id,skill_id)
);
CREATE TABLE IF NOT EXISTS skill_index (
  root TEXT NOT NULL, file TEXT NOT NULL, modified TEXT NOT NULL, bytes INTEGER NOT NULL,
  name TEXT NOT NULL, description TEXT NOT NULL, revision TEXT NOT NULL,
  PRIMARY KEY(root,file)
);
CREATE UNIQUE INDEX IF NOT EXISTS managed_skill_scope_name ON managed_skills(coalesce(scene_id,''),name);
CREATE TABLE IF NOT EXISTS skill_revisions (
  skill_id TEXT NOT NULL REFERENCES managed_skills(id), revision INTEGER NOT NULL, description TEXT NOT NULL,
  digest TEXT NOT NULL, PRIMARY KEY(skill_id,revision)
);
CREATE TABLE IF NOT EXISTS conversation_installed_skills (
  skill_id TEXT NOT NULL, revision INTEGER NOT NULL, PRIMARY KEY(skill_id,revision),
  FOREIGN KEY(skill_id,revision) REFERENCES skill_revisions(skill_id,revision) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS skill_candidates (
  id TEXT PRIMARY KEY, skill_id TEXT NOT NULL REFERENCES managed_skills(id), owner TEXT NOT NULL REFERENCES scenes(id),
  base_rev INTEGER NOT NULL, before TEXT NOT NULL, body TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'draft',
  replay_digest TEXT, report TEXT, applied_rev INTEGER
);
CREATE TABLE IF NOT EXISTS skill_candidate_sources (
  candidate_id TEXT PRIMARY KEY REFERENCES skill_candidates(id) ON DELETE CASCADE,
  task_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TRIGGER IF NOT EXISTS skill_candidate_source_removed BEFORE DELETE ON turns BEGIN
  DELETE FROM skill_candidates WHERE id IN (SELECT candidate_id FROM skill_candidate_sources WHERE task_id=OLD.id)
    AND state IN ('draft','validated','failed');
END;
CREATE TABLE IF NOT EXISTS task_skill_usage (
  task_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  skill_id TEXT NOT NULL, name TEXT NOT NULL, revision INTEGER NOT NULL,
  PRIMARY KEY(task_id,skill_id,revision)
);
CREATE TABLE IF NOT EXISTS task_skill_feedback (
  task_id TEXT NOT NULL, skill_id TEXT NOT NULL, revision INTEGER NOT NULL,
  reason TEXT NOT NULL CHECK(reason IN ('format','citation','rejected')),
  PRIMARY KEY(task_id,skill_id,revision,reason),
  FOREIGN KEY(task_id,skill_id,revision) REFERENCES task_skill_usage(task_id,skill_id,revision) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS skill_regression_policies (
  scene_id TEXT PRIMARY KEY REFERENCES scenes(id) ON DELETE CASCADE,
  since_feedback INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS skill_regression_events (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  task_id TEXT NOT NULL, skill_id TEXT NOT NULL, revision INTEGER NOT NULL, reason TEXT NOT NULL,
  FOREIGN KEY(task_id,skill_id,revision,reason) REFERENCES task_skill_feedback(task_id,skill_id,revision,reason) ON DELETE CASCADE
);
CREATE TRIGGER IF NOT EXISTS skill_regression_event AFTER INSERT ON task_skill_feedback BEGIN
  INSERT INTO skill_regression_events(task_id,skill_id,revision,reason)
  VALUES(NEW.task_id,NEW.skill_id,NEW.revision,NEW.reason);
END;
CREATE TABLE IF NOT EXISTS skill_regression_states (
  scene_id TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE,
  skill_id TEXT NOT NULL, revision INTEGER NOT NULL,
  paused INTEGER NOT NULL, since_feedback INTEGER NOT NULL,
  PRIMARY KEY(scene_id,skill_id,revision)
);
CREATE TABLE IF NOT EXISTS action_confirmations (
  kind TEXT NOT NULL, id TEXT NOT NULL, scene_id TEXT NOT NULL REFERENCES scenes(id) ON DELETE CASCADE,
  task_id TEXT REFERENCES turns(id) ON DELETE CASCADE, label TEXT NOT NULL, state TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  expires_at TEXT, PRIMARY KEY(kind,id)
);
CREATE INDEX IF NOT EXISTS action_confirmations_scene ON action_confirmations(scene_id,state,created_at);
CREATE TRIGGER IF NOT EXISTS confirmation_patch_insert AFTER INSERT ON patches BEGIN
  INSERT INTO action_confirmations(kind,id,scene_id,task_id,label,state,expires_at)
  VALUES('patch',NEW.id,NEW.scene_id,NEW.task_id,NEW.path,
    CASE WHEN NEW.state='pending' THEN 'pending' ELSE 'approved' END,
    (SELECT strftime('%Y-%m-%dT%H:%M:%fZ',created_at,'+1 day') FROM turns WHERE id=NEW.task_id));
END;
CREATE TRIGGER IF NOT EXISTS confirmation_patch_update AFTER UPDATE OF state ON patches BEGIN
  UPDATE action_confirmations SET state=CASE NEW.state WHEN 'pending' THEN 'pending'
    WHEN 'rejected' THEN 'rejected' WHEN 'expired' THEN 'expired'
    WHEN 'conflict' THEN 'expired' ELSE 'approved' END WHERE kind='patch' AND id=NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS confirmation_candidate_update AFTER UPDATE OF state ON candidates
WHEN NEW.state IN ('validated','published','rejected','failed') BEGIN
  INSERT INTO action_confirmations(kind,id,scene_id,task_id,label,state)
  VALUES('memory-candidate',NEW.id,NEW.scene_id,(SELECT task_id FROM candidate_evidence WHERE candidate_id=NEW.id),
    '记忆候选 · v'||NEW.base_rev,
    CASE NEW.state WHEN 'validated' THEN 'pending' WHEN 'published' THEN 'approved'
      WHEN 'failed' THEN 'expired' ELSE 'rejected' END)
  ON CONFLICT(kind,id) DO UPDATE SET state=excluded.state;
END;
CREATE TRIGGER IF NOT EXISTS confirmation_skill_update AFTER UPDATE OF state ON skill_candidates
WHEN NEW.state IN ('validated','published','rejected','failed') BEGIN
  INSERT INTO action_confirmations(kind,id,scene_id,label,state)
  VALUES('skill-candidate',NEW.id,NEW.owner,
    (SELECT name FROM managed_skills WHERE id=NEW.skill_id),
    CASE NEW.state WHEN 'validated' THEN 'pending' WHEN 'published' THEN 'approved'
      WHEN 'failed' THEN 'expired' ELSE 'rejected' END)
  ON CONFLICT(kind,id) DO UPDATE SET state=excluded.state;
END;
CREATE TRIGGER IF NOT EXISTS confirmation_candidate_delete AFTER DELETE ON candidates BEGIN
  DELETE FROM action_confirmations WHERE kind='memory-candidate' AND id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS confirmation_skill_delete AFTER DELETE ON skill_candidates BEGIN
  DELETE FROM action_confirmations WHERE kind='skill-candidate' AND id=OLD.id;
END;
INSERT OR IGNORE INTO action_confirmations(kind,id,scene_id,task_id,label,state,created_at,expires_at)
SELECT 'patch',p.id,p.scene_id,p.task_id,p.path,
  CASE p.state WHEN 'pending' THEN 'pending' WHEN 'rejected' THEN 'rejected'
    WHEN 'expired' THEN 'expired' WHEN 'conflict' THEN 'expired' ELSE 'approved' END,
  t.created_at,strftime('%Y-%m-%dT%H:%M:%fZ',t.created_at,'+1 day')
FROM patches p JOIN turns t ON t.id=p.task_id;
INSERT OR IGNORE INTO action_confirmations(kind,id,scene_id,task_id,label,state)
SELECT 'memory-candidate',c.id,c.scene_id,e.task_id,'记忆候选 · v'||c.base_rev,
  CASE c.state WHEN 'validated' THEN 'pending' WHEN 'rejected' THEN 'rejected' ELSE 'approved' END
FROM candidates c LEFT JOIN candidate_evidence e ON e.candidate_id=c.id
WHERE c.state IN ('validated','published','rejected','rolled-back');
INSERT OR IGNORE INTO action_confirmations(kind,id,scene_id,label,state)
SELECT 'skill-candidate',c.id,c.owner,s.name,
  CASE c.state WHEN 'validated' THEN 'pending' WHEN 'rejected' THEN 'rejected' ELSE 'approved' END
FROM skill_candidates c JOIN managed_skills s ON s.id=c.skill_id
WHERE c.state IN ('validated','published','rejected','rolled-back');
