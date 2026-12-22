"""OAuth broker for Mojility Connect. Only enrolled operator machines can start or use a connection."""
import base64
from decimal import Decimal
import hashlib
import hmac
import html
import json
import os
from pathlib import Path
import re
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

import boto3
from botocore.exceptions import ClientError

AUTHORIZATION_ENDPOINT = "https://appcenter.intuit.com/connect/oauth2"
TOKEN_ENDPOINT = "https://oauth.platform.intuit.com/oauth2/v1/tokens/bearer"
REVOKE_ENDPOINT = "https://developer.api.intuit.com/v2/oauth2/tokens/revoke"
ACCOUNTING_SCOPE = "com.intuit.quickbooks.accounting"
CONTRACT_VERSION = "3"
ENVIRONMENTS = ("sandbox", "production")
SESSION_SECONDS = {"now": 600, "invitation": 7 * 24 * 3600}
MAX_INPUT = 16384
HEADERS = {
    "cache-control": "no-store, no-cache, max-age=0",
    "pragma": "no-cache",
    "referrer-policy": "no-referrer",
    "x-content-type-options": "nosniff",
    "content-security-policy": "default-src 'none'; style-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    "x-qbo-contract-version": CONTRACT_VERSION,
}
PAGES = {
    "/auth/success": ("QuickBooks is connected", "You can close this tab. Mojility will confirm the connection with you."),
    "/auth/failure": ("QuickBooks was not connected", "Nothing was shared with Mojility. If you used a link from us, you can open it again. If it no longer works, ask us for a new one."),
}
PAGES.update(json.loads((Path(__file__).parent / "pages.json").read_text()))
INVITATION = PAGES.pop("invitation")
INVITATION_CLOSED = PAGES.pop("invitation-closed")
STYLES = (Path(__file__).parent / "style.css").read_text()
table = boto3.resource("dynamodb").Table(os.environ["SESSION_TABLE"])
secrets = boto3.client("secretsmanager")
# Replaceable boundary clock; tests never read wall time.
now = lambda: int(time.time())


def handler(event, _context):
    path = event.get("rawPath", "/")
    try:
        method = event.get("requestContext", {}).get("http", {}).get("method", "")
        if not isinstance(event.get("body") or "", str) or len(event.get("body") or "") > MAX_INPUT:
            raise ValueError("oversized body")
        query = event.get("rawQueryString", "")
        if len(path) > 256 or len(query) > MAX_INPUT:
            raise ValueError("oversized request")
        params = event.get("queryStringParameters") or {}
        if not isinstance(params, dict) or any(not isinstance(v, str) or len(v) > 4096 for v in params.values()):
            raise ValueError("invalid query")
        # Reject duplicate callback parameters rather than accept ambiguous state.
        if query and any(len(v) != 1 for v in urllib.parse.parse_qs(query, keep_blank_values=True).values()):
            raise ValueError("duplicate query")
        if method == "GET" and path == "/style.css":
            return {"statusCode": 200, "headers": {**HEADERS, "content-type": "text/css; charset=utf-8"}, "body": STYLES}
        if method == "GET" and path in PAGES:
            return page(*PAGES[path])
        if method == "GET" and path.startswith("/invite/"):
            return invitation_page(path)
        if method == "GET" and path == "/callback":
            return oauth_callback(params)
        if method == "POST" and path in ("/sessions", "/tokens/refresh", "/tokens/revoke"):
            return operator_request(path, event)
        if method == "GET" and path.startswith("/sessions/"):
            return poll_session(path, event)
        return response(404, {"error": "not_found"})
    except (ValueError, TypeError, KeyError, UnicodeError):
        return redirect(False) if path == "/callback" else response(400, {"error": "invalid_request"})
    except Exception:
        # AWS/HTTP exceptions can contain credentials or upstream response bodies.
        return redirect(False) if path == "/callback" else response(502, {"error": "service_unavailable"})


def read_body(event):
    body = event.get("body") or "{}"
    if not isinstance(body, str) or len(body) > MAX_INPUT:
        raise ValueError("invalid body")
    if event.get("isBase64Encoded"):
        body = base64.b64decode(body, validate=True).decode("utf-8")
    value = json.loads(body)
    if not isinstance(value, dict):
        raise ValueError("expected object")
    return value


def valid_text(value):
    return isinstance(value, str) and 0 < len(value) <= 4096 and not any(ord(c) < 32 for c in value)


def bearer(event):
    headers = {k.lower(): v for k, v in (event.get("headers") or {}).items()}
    authorization = headers.get("authorization", "")
    return authorization[7:] if authorization.startswith("Bearer ") and valid_text(authorization[7:]) else None


def operator_request(path, event):
    """Without this check, anyone could send out a genuine link and collect the resulting tokens."""
    key = bearer(event)
    enrolled = [value for value in os.environ.get("OPERATOR_KEY_SHA256S", "").split(",") if re.fullmatch(r"[0-9a-f]{64}", value)]
    if key is None or not any([hmac.compare_digest(value, sha256(key)) for value in enrolled]):
        return response(403, {"error": "operator_key_rejected"})
    body = read_body(event)
    if body.get("environment") not in ENVIRONMENTS:
        return response(400, {"error": "invalid_environment"})
    try:
        return create_session(body) if path == "/sessions" else token_operation(path, body)
    except EnvironmentUnavailable:
        return response(503, {"error": "environment_unavailable"})


def create_session(body):
    environment, delivery = body["environment"], body.get("delivery")
    if delivery not in SESSION_SECONDS:
        raise ValueError("invalid delivery")
    credentials = client_credentials(environment)
    session_id = uuid.uuid4().hex
    state = f"{session_id}.{uuid.uuid4().hex}"
    poll_secret = uuid.uuid4().hex + uuid.uuid4().hex
    expires_at = now() + SESSION_SECONDS[delivery]
    query = urllib.parse.urlencode({"client_id": credentials["client_id"], "redirect_uri": os.environ["REDIRECT_URI"],
                                  "response_type": "code", "scope": ACCOUNTING_SCOPE, "state": state})
    authorization_url = f"{AUTHORIZATION_ENDPOINT}?{query}"
    table.put_item(Item={"session_id": session_id, "state": state, "environment": environment, "delivery": delivery,
                         "authorization_url": authorization_url,
                         "poll_secret_sha256": sha256(poll_secret), "status": "pending",
                         "expires_at": expires_at}, ConditionExpression="attribute_not_exists(session_id)")
    created = {"session_id": session_id, "poll_secret": poll_secret,
               "authorization_url": authorization_url, "expires_at": expires_at}
    if delivery == "invitation":
        created["invitation_url"] = urllib.parse.urljoin(os.environ["REDIRECT_URI"], f"/invite/{session_id}")
    return response(201, created)


def invitation_page(path):
    session_id = path.removeprefix("/invite/")
    item = get_session(session_id) if re.fullmatch(r"[0-9a-f]{32}", session_id) else None
    # One answer for unknown, used and expired links, so the page confirms nothing to a guesser.
    if not item or item["delivery"] != "invitation" or item["status"] != "pending" or item["expires_at"] <= now():
        return page(*INVITATION_CLOSED, status=410)
    return page(*INVITATION, action=("Continue to QuickBooks", item["authorization_url"]))


def get_session(session_id):
    return table.get_item(Key={"session_id": session_id}, ConsistentRead=True).get("Item")


def claim(item, expected, target):
    try:
        table.update_item(
            Key={"session_id": item["session_id"]},
            UpdateExpression="SET #status = :target",
            ConditionExpression="#status = :expected AND expires_at > :now",
            ExpressionAttributeNames={"#status": "status"},
            ExpressionAttributeValues={":target": target, ":expected": expected, ":now": now()},
        )
        return True
    except ClientError as error:
        if error.response["Error"]["Code"] == "ConditionalCheckFailedException":
            return False
        raise


def finish(item, status, **fields):
    values = {":status": status, ":exchanging": "exchanging"}
    updates = ["#status = :status"]
    names = {"#status": "status"}
    for key, value in fields.items():
        values[f":{key}"] = value
        names[f"#{key}"] = key
        updates.append(f"#{key} = :{key}")
    table.update_item(Key={"session_id": item["session_id"]},
                      UpdateExpression="SET " + ", ".join(updates),
                      ConditionExpression="#status = :exchanging",
                      ExpressionAttributeNames=names, ExpressionAttributeValues=values)


def oauth_callback(params):
    state = params.get("state", "")
    if not re.fullmatch(r"[0-9a-f]{32}\.[0-9a-f]{32}", state):
        return redirect(False)
    item = get_session(state.split(".")[0])
    if not item or item["expires_at"] <= now() or not hmac.compare_digest(item["state"], state):
        return redirect(False)
    if "error" in params and item["delivery"] == "invitation":
        # Someone who cancels at Intuit can open the same link again.
        return redirect(False)
    if not claim(item, "pending", "exchanging"):
        return redirect(False)
    if "error" in params or not valid_text(params.get("code")) or not re.fullmatch(r"[0-9]{1,32}", params.get("realmId", "")):
        finish(item, "failed")
        return redirect(False)
    try:
        credentials = client_credentials(item["environment"])
        token = exchange_token(credentials, {"grant_type": "authorization_code", "code": params["code"],
                                             "redirect_uri": os.environ["REDIRECT_URI"]})
        finish(item, "complete", token=token, realm_id=params["realmId"],
               client_id=credentials["client_id"], redirect_uri=os.environ["REDIRECT_URI"])
    except Exception:
        finish(item, "failed")
        return redirect(False)
    return redirect(True)


def poll_session(path, event):
    session_id = path.removeprefix("/sessions/")
    if not re.fullmatch(r"[0-9a-f]{32}", session_id):
        raise ValueError("invalid session")
    poll_secret = bearer(event)
    # Query credentials are deliberately rejected: URLs leak into access logs.
    if poll_secret is None or (event.get("queryStringParameters") or {}).get("poll_secret") is not None:
        return response(403, {"error": "invalid_poll_secret"})
    item = get_session(session_id)
    if not item:
        return response(404, {"error": "session_not_found"})
    if not hmac.compare_digest(item["poll_secret_sha256"], sha256(poll_secret)):
        return response(403, {"error": "invalid_poll_secret"})
    if item["expires_at"] <= now():
        return response(410, {"error": "session_expired"})
    if item["status"] in ("pending", "exchanging"):
        return response(202, {"status": "pending"})
    if item["status"] == "failed":
        return response(400, {"error": "authorization_failed"})
    token = item.get("token", {})
    expiry = token.get("expires_in")
    if isinstance(expiry, Decimal) and expiry == expiry.to_integral_value():
        token = {**token, "expires_in": int(expiry)}
    payload = {**token, "realm_id": item.get("realm_id"), "client_id": item.get("client_id"),
               "redirect_uri": item.get("redirect_uri"), "environment": item["environment"]}
    delivered = response(200, payload)
    if item["status"] != "complete" or not claim(item, "complete", "delivered"):
        return response(409, {"error": "session_consumed"})
    # Claim precedes delivery. A lost response requires reconnecting, never replay.
    table.delete_item(Key={"session_id": session_id}, ConditionExpression="#status = :delivered",
                      ExpressionAttributeNames={"#status": "status"},
                      ExpressionAttributeValues={":delivered": "delivered"})
    return delivered


class ReauthorizationRequired(Exception):
    """Intuit rejected the grant itself; only a new authorization can recover."""


def token_operation(path, body):
    token = body.get("refresh_token")
    if not valid_text(token):
        return response(400, {"error": "invalid_refresh_token"})
    try:
        credentials = client_credentials(body["environment"])
        if path == "/tokens/revoke":
            upstream(credentials, REVOKE_ENDPOINT, {"token": token}, json_body=True)
            return response(200, {"status": "revoked"})
        result = exchange_token(credentials, {"grant_type": "refresh_token", "refresh_token": token})
        return response(200, result)
    except ReauthorizationRequired:
        if path == "/tokens/refresh":
            return response(401, {"error": "reconnect_required"})
        return response(502, {"error": "revoke_failed"})
    except EnvironmentUnavailable:
        raise
    except Exception:
        return response(502, {"error": "revoke_failed" if path.endswith("revoke") else "refresh_failed"})


class EnvironmentUnavailable(Exception):
    """No Intuit keys are stored for this environment yet."""


def client_credentials(environment):
    secret_id = os.environ[f"{environment.upper()}_SECRET_ID"]
    value = json.loads(secrets.get_secret_value(SecretId=secret_id)["SecretString"])
    if not all(valid_text(value.get(key)) and value[key] != "replace-me" for key in ("client_id", "client_secret")):
        raise EnvironmentUnavailable()
    return value


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise ValueError("unexpected upstream redirect")


def open_http(request, timeout):
    """HTTP gateway; tests replace this boundary without opening sockets."""
    return urllib.request.build_opener(NoRedirect()).open(request, timeout=timeout)


def upstream(credentials, endpoint, fields, json_body=False):
    basic = base64.b64encode(f"{credentials['client_id']}:{credentials['client_secret']}".encode()).decode("ascii")
    body = (json.dumps(fields) if json_body else urllib.parse.urlencode(fields)).encode()
    request = urllib.request.Request(endpoint, data=body, method="POST", headers={
        "Authorization": f"Basic {basic}", "Accept": "application/json",
        "Content-Type": "application/json" if json_body else "application/x-www-form-urlencoded"})
    # No retries: exchange/rotation/revocation may already have taken effect.
    try:
        with open_http(request, timeout=10) as reply:
            data = reply.read(MAX_INPUT + 1)
    except urllib.error.HTTPError as error:
        with error:
            rejected = error.code == 400 and upstream_error_code(error.read(MAX_INPUT + 1)) == "invalid_grant"
        # Raise outside the handler so upstream text is never chained into tracebacks.
        if rejected:
            raise ReauthorizationRequired() from None
        raise RuntimeError("upstream request failed") from None
    if len(data) > MAX_INPUT:
        raise ValueError("oversized upstream response")
    return json.loads(data) if data else {}


def upstream_error_code(data):
    """Return only the OAuth error code; descriptions may echo request details."""
    try:
        value = json.loads(data) if len(data) <= MAX_INPUT else None
    except ValueError:
        return None
    return value.get("error") if isinstance(value, dict) else None


def exchange_token(credentials, fields):
    result = upstream(credentials, TOKEN_ENDPOINT, fields)
    if not isinstance(result, dict) or not all(valid_text(result.get(key)) for key in ("access_token", "refresh_token")):
        raise ValueError("invalid token response")
    expiry = result.get("expires_in")
    if isinstance(expiry, bool) or not isinstance(expiry, int) or expiry <= 0:
        raise ValueError("invalid token expiry")
    return {key: result[key] for key in ("access_token", "refresh_token", "expires_in")}


def sha256(value):
    return hashlib.sha256(value.encode()).hexdigest()


def response(status, payload):
    return {"statusCode": status, "headers": {**HEADERS, "content-type": "application/json"}, "body": json.dumps(payload)}


def page(title, message, action=None, status=200):
    paragraphs = "".join(f"<p>{html.escape(part)}</p>" for part in message.split("\n\n"))
    if action:
        label, url = action
        paragraphs += f'<p><a class="action" href="{html.escape(url)}">{html.escape(label)}</a></p>'
    body = f'''<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{html.escape(title)} | Mojility</title><link rel="stylesheet" href="/style.css"></head><body><header><a href="/">Mojility</a><span>Mojility Connect</span></header><main><h1>{html.escape(title)}</h1>{paragraphs}</main><footer><nav><a href="/">Home</a><a href="/privacy">Privacy</a><a href="/terms">Terms</a><a href="/connect">Connect</a><a href="/disconnect">Disconnect</a></nav><p>Support: <a href="mailto:info@mojility.ca">info@mojility.ca</a></p></footer></body></html>'''
    return {"statusCode": status, "headers": {**HEADERS, "content-type": "text/html; charset=utf-8"}, "body": body}


def redirect(success):
    return {"statusCode": 302, "headers": {**HEADERS, "location": "/auth/success" if success else "/auth/failure"}, "body": ""}
