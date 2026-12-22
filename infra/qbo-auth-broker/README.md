# QBO Auth Broker

OAuth broker for Mojility Connect. It connects QuickBooks companies, Mojility's
own and its clients', to the `qbo` CLI. The AWS stack is in ca-central-1: API
Gateway, Python 3.12 Lambda, DynamoDB TTL sessions, Secrets Manager, ACM and an
existing Route 53 zone. The broker handles OAuth code exchange, refresh and
revocation. It does not call accounting APIs, process payments or train AI models.

## Verify and package

uv is required for the locked audit tools, lock export and runtime packaging.

```sh
uv sync --locked --project infra/qbo-auth-broker
uv run --locked --project infra/qbo-auth-broker python -m unittest discover -s infra/qbo-auth-broker/tests -v
infra/qbo-auth-broker/audit.sh
infra/qbo-auth-broker/package.sh
```

`package.sh` stages only `lambda/app.py`, the approved pages and stylesheet,
and the runtime closure exported from `uv.lock`. It excludes source tests,
credentials and
bytecode caches. The bundled boto3/botocore versions are audited rather than
relying on an unspecified Lambda-supplied SDK. Foundry maintains the nested
Python project. Re-audit the lock when
upgrading; never suppress fixed advisories. The archive is written to
`infra/qbo-auth-broker/dist/qbo-auth-broker.zip`.

## Owner-operated deployment

Deployment and credential changes require explicit owner operation. The
privacy and terms proposals in `/privacy` and `/terms` need owner review
before publication, including retention, contact and legal commitments.
This implementation does not establish organizational policy or prove the
controls used in any Intuit questionnaire. Do not submit forms based only
on these tests.

Review `template.yaml` and configure non-secret `deploy.env` values for
`AWS_REGION=ca-central-1`, `STACK_NAME`, `AUTH_DOMAIN_NAME`,
`EXISTING_HOSTED_ZONE_ID`, `LAMBDA_CODE_S3_BUCKET` and `LAMBDA_CODE_S3_KEY`.
Set `OPERATOR_KEY_SHA256S` to the fingerprint that `qbo setup` prints on each
Mac that may use the broker, separated by commas. Remove a fingerprint and
deploy again to lock a machine out. The script stops if `AWS_REGION` is not
`ca-central-1`.
Then, only after review and explicit authorization, the owner can run:

```sh
infra/qbo-auth-broker/deploy.sh
```

The script packages, uploads and updates CloudFormation. It must not be run
as part of autonomous checks. Register the exact broker `/callback` HTTPS
URI with Intuit. Manage the client ID/client secret JSON only through AWS
Secrets Manager using an approved secure interface. Never pass secret JSON
in command arguments, environment files, logs or documentation. The template
creates one placeholder secret for sandbox and one for production. A request for
an environment that still has the placeholder gets HTTP 503
`environment_unavailable`; the other environment keeps working.

Keep API Gateway/Lambda access and diagnostic logs free of authorization
headers, query strings, request/response bodies and events. Callback queries
contain authorization codes even though browser responses redirect cleanly.
The code does not log events or upstream bodies; external logging settings
still require owner verification. Sessions temporarily hold tokens in
DynamoDB, which uses AWS encryption at rest; TTL deletion is asynchronous.
The CLI receives tokens once and stores them in the platform secret store.
Review deployed IAM, encryption, logging, retention and abuse controls before
live use; this change does not assert they were externally verified.

## Page content status

`lambda/app.py` serves `lambda/pages.json`. The current text covers client use
and is a draft. The owner must approve it before it is deployed.
The deployment uses a content-addressed S3 key so a code change updates Lambda.
The audit checks every pinned transitive runtime dependency exported from
`uv.lock`; it skips dependency resolution because the export is complete.

## Routes

Public GET routes: `/`, `/privacy`, `/terms`, `/connect`, `/disconnect`,
`/launch`, `/auth/success`, `/auth/failure`. GET `/callback` always returns a
302 to a clean result route. All application responses set no-store/no-cache,
no-referrer, nosniff and a restrictive CSP.

GET `/invite/{session}` is the page a client opens. It explains the request and
links to Intuit. An invitation lasts 7 days. Cancelling at Intuit leaves the link
usable. Unknown, used and expired links all return the same HTTP 410 page.

API routes: POST `/sessions`, GET `/sessions/{id}`, POST `/tokens/refresh`,
POST `/tokens/revoke`. Every POST needs `Authorization: Bearer <operator key>`
and an `environment` in its JSON body. Without the operator key anyone could
send a client a genuine link and collect the tokens. The broker stores only the
key's SHA-256 fingerprint. Polling uses the session's own poll secret as the
bearer value. See [the executable v3 contract](../../contracts/broker-v3.json),
verified by both sides in this repository's gates.

Conditional DynamoDB claims block duplicate code exchange and token
delivery. Expiry is checked independently of TTL cleanup. A claim followed
by process failure or a lost delivery response requires reconnecting; no
exactly-once or recoverable delivery guarantee is made. Upstream token and
revoke calls have a 10 second timeout and are not retried.

Refresh maps only Intuit's HTTP 400 `invalid_grant` to HTTP 401
`{"error": "reconnect_required"}`; the broker reads just the OAuth error
code from a bounded upstream body. Every other upstream failure, including
rejected broker client credentials, returns a generic 502 with no upstream
text.

## Remaining live checks

With a separately configured Intuit sandbox company, the owner still needs
to verify DNS/TLS, browser authorization, actual DynamoDB conditions/IAM,
Secrets Manager access, refresh rotation, revocation, CLI secret-store
storage, reconnection and customer lookup end to end. No live sandbox check,
external scan, MFA enforcement or provider no-training configuration has
been verified by this work. Intuit's documented
[OAuth revocation interface](https://developer.intuit.com/app/developer/qbo/docs/develop/authentication-and-authorization/oauth-2.0)
is the reference for the revoke request; local doubles do not prove Intuit
service behavior.


`requirements.txt` is a generated runtime-only compatibility export for
`audit.sh`. `uv.lock` remains authoritative. Regenerate from the repository
root with:

```sh
uv export --locked --project infra/qbo-auth-broker --no-dev --no-emit-project --no-hashes --no-header --output-file infra/qbo-auth-broker/requirements.txt
```

`audit.sh` rejects an export that differs from the lock, runs `uv sync --locked`
for the broker project, and uses `infra/qbo-auth-broker/.venv/bin/pip-audit`.
The auditor is a locked development dependency and is excluded from runtime
exports and deployment packages.
