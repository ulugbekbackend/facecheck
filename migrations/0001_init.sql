CREATE TABLE api_clients (
  id uuid PRIMARY KEY,
  name varchar(120) NOT NULL,
  api_key_hash varchar(64) NOT NULL UNIQUE,
  is_active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE subjects (
  id uuid PRIMARY KEY,
  client_id uuid NOT NULL REFERENCES api_clients(id),
  external_id varchar(255) NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz
);
CREATE INDEX ix_subjects_client_id ON subjects (client_id);
CREATE UNIQUE INDEX uq_subjects_client_external_active
  ON subjects (client_id, external_id) WHERE deleted_at IS NULL;

CREATE TABLE face_templates (
  id uuid PRIMARY KEY,
  subject_id uuid NOT NULL REFERENCES subjects(id) ON DELETE CASCADE,
  embedding bytea NOT NULL,            -- 128 x float32 little-endian
  model_name varchar(50) NOT NULL,
  model_version varchar(100) NOT NULL,
  quality_score double precision NOT NULL,
  image_key varchar(512),
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ix_face_templates_subject_id ON face_templates (subject_id);

CREATE TABLE verifications (
  id uuid PRIMARY KEY,
  client_id uuid NOT NULL REFERENCES api_clients(id),
  subject_id uuid REFERENCES subjects(id),
  type varchar(16) NOT NULL,           -- pair | subject
  status varchar(32) NOT NULL,         -- success | no_face | multiple_faces | low_quality | error
  decision varchar(16),
  is_match boolean,
  score double precision,
  threshold double precision,
  model_name varchar(50),
  model_version varchar(100),
  image1_sha256 varchar(64),
  image2_sha256 varchar(64),
  image1_key varchar(512),
  image2_key varchar(512),
  idempotency_key varchar(255),
  duration_ms integer NOT NULL,
  error_code varchar(64),
  created_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT uq_verifications_client_idem UNIQUE (client_id, idempotency_key)
);
CREATE INDEX ix_verifications_client_created ON verifications (client_id, created_at);
CREATE INDEX ix_verifications_subject_created ON verifications (subject_id, created_at);
