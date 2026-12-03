# facecheck

Fast, self-hosted face verification service in Rust: 1:1 compare, enroll, audit history in PostgreSQL.

> **No liveness detection.** facecheck tells whether two photos show the same person. It cannot tell a
> live person from a photo, a screen or a mask. Do not use it alone to protect anything that matters.

## Features

- Find faces in a photo and rate their quality (`/v1/detect`).
- Compare two photos: same person or not (`/v1/verify`).
- Enroll a person with 1 to 5 photos and check later photos against them (`/v1/subjects/...`).
- Every check is written to PostgreSQL (audit history with filters and cursor paging).
- API keys per client, an admin API to manage them, per-client rate limit.
- Idempotent requests (`Idempotency-Key`), so a retry never creates a second check.
- OpenAPI document with Swagger UI (`/docs`) and ReDoc (`/redoc`).
- One JSON log line per request, health probes, a bounded request queue that answers `503` instead of piling up.

## Quick start (Docker)

```sh
cp .env.example .env
# edit .env: set DB_NAME, DB_USER, DB_PASSWORD, DB_PORT, API_PORT and ADMIN_API_KEY
docker compose up --build
```

`DB_HOST` is set to the compose database for you. The first build compiles OpenCV from source and takes
a while; it is cached afterwards.

Create an API client (the key is printed once):

```sh
docker compose run --rm --no-deps migrate create-client --name my-app
```

Or with the admin API (needs `ADMIN_API_KEY`, at least 32 characters):

```sh
curl -X POST "$API_URL/v1/admin/clients" \
  -H "X-Admin-Key: $ADMIN_API_KEY" -H "Content-Type: application/json" \
  -d '{"name": "my-app"}'
```

Open `http://localhost:$API_PORT/docs` for the interactive documentation. The "Authorize" button takes
the API key (`X-API-Key`) and the admin key (`X-Admin-Key`).

The API is published on `127.0.0.1` by default. Set `API_BIND` in `.env` to publish it elsewhere.

> **Windows (Docker Desktop):** use `127.0.0.1` in URLs, not `localhost`. `localhost` first tries IPv6, which
> the published port does not serve, and every request then waits about 200 ms before falling back to IPv4.
> The service itself is not slow: `http://127.0.0.1:$API_PORT/health/live` answers in a few milliseconds.

## Examples

`API_URL` is the address of the service, `API_KEY` a client key.

```sh
# Are these two photos the same person?
curl -X POST "$API_URL/v1/verify" -H "X-API-Key: $API_KEY" \
  -H "Idempotency-Key: order-1234" \
  -F image1=@a.jpg -F image2=@b.jpg
# {"id":"...","is_match":true,"score":0.81,"threshold":0.363,"decision":"match", ...}

# Enroll a person with up to 5 photos, then check a new photo against them.
curl -X POST "$API_URL/v1/subjects/user-42/enroll" -H "X-API-Key: $API_KEY" \
  -F images=@one.jpg -F images=@two.jpg
curl -X POST "$API_URL/v1/subjects/user-42/verify" -H "X-API-Key: $API_KEY" -F image=@new.jpg

# Faces in a photo and their quality (nothing is stored).
curl -X POST "$API_URL/v1/detect" -H "X-API-Key: $API_KEY" -F image=@photo.jpg

# History, newest first.
curl "$API_URL/v1/verifications?status=no_face&limit=20" -H "X-API-Key: $API_KEY"

# Forget a person (history records stay, their photos go).
curl -X DELETE "$API_URL/v1/subjects/user-42" -H "X-API-Key: $API_KEY"
```

Images must be JPEG or PNG. The `decision` is `match` (score at or above the threshold), `review` (just
below it, within `REVIEW_MARGIN`) or `no_match`; `is_match` is true only for `match`.

## Errors

Every error is `{"error": {"code": "...", "message": "...", "details": {...}}}`, and every response has an
`X-Request-ID` header.

| Code | Status | Meaning |
|---|---|---|
| `no_face` | 422 | No face found. `details.image` tells which upload (1-based) when there are several. |
| `multiple_faces` | 422 | More than one face (`details.faces`), unless `LARGEST_FACE_ONLY=true`. |
| `low_quality` | 422 | `details.reasons` and `details.metrics` say why (blurry, too small, head turned, ...). |
| `invalid_image` | 400 | Not a JPEG/PNG, or it cannot be decoded. |
| `validation_error` | 422 | A field is missing or invalid (`details.errors`). |
| `payload_too_large` | 413 | The request is above `5 x MAX_IMAGE_MB + 1 MiB`, or one image above `MAX_IMAGE_MB`. |
| `unauthorized` | 401 | Missing, wrong or deactivated key. |
| `rate_limited` | 429 | Over the client's limit. Wait `Retry-After` seconds. |
| `server_busy` | 503 | The queue is full. Retry after `Retry-After` seconds; nothing was recorded. |
| `subject_not_found` | 404 | Unknown person. |
| `not_found` | 404 | Unknown resource. |
| `model_mismatch` | 409 | The person was enrolled with another model version; enroll again. |
| `idempotency_conflict` | 409 | The `Idempotency-Key` was used with different images. |
| `internal_error` | 500 | Unexpected; details are only in the server log. |

## Idempotency and retries

Send an `Idempotency-Key` (1 to 255 characters) with `/v1/verify` and `/v1/subjects/{id}/verify`. A repeat
with the same key and the same images returns the stored result (or the stored error) with the header
`Idempotent-Replayed: true` and does not create another record. The same key with different images is a
`409`. Keys are per client. Requests that are answered `503` were not recorded, so retrying them is safe
with or without a key.

## Configuration

Everything is read from the environment or a `.env` file. An empty value means "not set".

| Key | Default | Meaning |
|---|---|---|
| `DB_NAME`, `DB_USER`, `DB_PASSWORD`, `DB_HOST`, `DB_PORT` | required | PostgreSQL connection |
| `API_PORT` | required | Port the service listens on |
| `API_BIND` | `127.0.0.1` | Address compose publishes the API on (compose only) |
| `ADMIN_API_KEY` | empty | Enables the admin API; at least 32 characters |
| `MODELS_DIR` | `models` | Folder with the model files |
| `THRESHOLD` | `0.363` | Match threshold (cosine similarity) |
| `REVIEW_MARGIN` | `0.07` | Scores this far below the threshold are `review` |
| `LARGEST_FACE_ONLY` | `false` | Use the biggest face instead of failing on several |
| `WORKERS` | CPU count | Engine threads |
| `MAX_QUEUE` | `200` | Jobs allowed to wait; more get `503` |
| `MAX_QUEUE_MB` | `256` | Image megabytes allowed in the queue (a lone request always passes) |
| `MAX_IMAGE_MB` | `5` | Largest single image |
| `RATE_LIMIT_PER_MINUTE` | `600` | Per client; `0` turns it off |
| `STORE_IMAGES` | `false` | Keep the uploaded images on disk |
| `STORAGE_DIR` | `data/images` | Where images are kept |
| `RETENTION_DAYS` | `30` | Age after which `purge-images` removes stored images |
| `LOG_LEVEL` | `INFO` | `TRACE`, `DEBUG`, `INFO`, `WARN` or `ERROR` |
| `DOCS_ENABLED` | `true` | `false` removes `/docs`, `/redoc` and `/openapi.json` |

Run `facecheck purge-images` regularly (cron, a scheduled job) when `STORE_IMAGES=true`.

Commands: `facecheck serve` (default), `migrate`, `create-client --name X`, `purge-images`, `healthcheck`.

## Production

- Put a reverse proxy with TLS in front, for example `https://api.example.uz`. The service itself speaks plain HTTP.
- The proxy must accept bodies of at least `5 x MAX_IMAGE_MB + 1` MB (26 MB by default). With nginx:
  `client_max_body_size 26m;`
- The service listens on all interfaces inside its container; keep `API_BIND` on `127.0.0.1` and let the proxy reach it.
- Face embeddings and photos are biometric data. They are stored unencrypted. Protect the database and the disk, and check what the law
  of your country requires before you collect them.
- The runtime image needs a CPU with AVX2 (x86-64-v3).

## Performance

PERFORMANCE_PLACEHOLDER

## Architecture

`facecheck-core` is a standalone library (OpenCV only): decoding, quality rating and the YuNet + SFace engine.
`facecheck` is the HTTP service on top of it (axum, sqlx).

Model inference runs on `WORKERS` engine threads, each with its own copy of the models, fed by a bounded
queue. Threads were chosen over processes because nothing has to be copied between them and the models
exist only once per thread. HTTP and database work stay on the async runtime; OpenCV never runs there.
A crashed job is answered with a `500`, and its thread rebuilds its engine.

## Models and licenses

| Part | License |
|---|---|
| facecheck (this code) | MIT |
| YuNet face detector (`face_detection_yunet_2023mar`) | MIT |
| SFace recognizer (`face_recognition_sface_2021dec`) | Apache-2.0 |
| OpenCV | Apache-2.0 |

The models come from the [OpenCV Zoo](https://github.com/opencv/opencv_zoo). `scripts/download_models.sh`
downloads them and checks their sha256.

## Limitations

- No liveness detection (see the warning at the top).
- 1:1 only: you say which person to check against. There is no search over all people.
- Embeddings and stored photos are not encrypted.
- Scores of different models cannot be compared; after a model change people must be enrolled again.
- The runtime image is built for CPUs with AVX2.
- Only JPEG and PNG, at most 50 megapixels.

## Development

Everything needs OpenCV 5.1, so the easiest way is the development image:

```sh
docker build --target dev -t facecheck-dev .
sh scripts/download_models.sh
docker run --rm -v "$PWD:/app" -w /app facecheck-dev cargo test
```

Tests that need PostgreSQL use the `DB_*` variables and are skipped without a database; `REQUIRE_DB=1`
makes a missing database a failure (CI does that). Tests use a fake engine, so they need no models,
except the few that check the real engine.

Useful tools: `cargo run --release -p facecheck-core --bin bench` (time of each stage),
`--bin accuracy` (accuracy on real photos you provide), `-p loadtest` (load generator).

## Author

Ulugbek Yuldoshev
