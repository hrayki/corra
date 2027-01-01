import http from "node:http";

export const DEVICE_CODE = "ABCD-12345";

const part = (v: unknown) =>
  Buffer.from(JSON.stringify(v)).toString("base64url");

function token(): string {
  const hour = Math.floor(Date.now() / 1000) + 3600;
  const about = {
    chatgpt_account_id: "account-1",
    chatgpt_plan_type: "plus",
    chatgpt_user_id: "user-1",
  };
  const claims = {
    exp: hour,
    email: "someone@example.invalid",
    sub: "user-1",
    "https://api.openai.com/auth": about,
  };
  return [part({ alg: "none", typ: "JWT" }), part(claims), "signed"].join(".");
}

export class Issuer {
  allowed = false;
  url = "";
  private server = http.createServer((q, r) => {
    q.resume();
    const [status, body] = (q.url ?? "").startsWith("/oauth2/")
      ? this.grok(q.url ?? "")
      : this.answer(q.url ?? "");
    r.writeHead(status, { "content-type": "application/json" });
    r.end(JSON.stringify(body));
  });

  static async open(): Promise<Issuer> {
    const i = new Issuer();
    await new Promise<void>((ok) => i.server.listen(0, "127.0.0.1", ok));
    i.url = `http://127.0.0.1:${(i.server.address() as { port: number }).port}`;
    return i;
  }

  private grok(url: string): [number, unknown] {
    if (url === "/oauth2/device/code")
      return [
        200,
        {
          device_code: "device-1",
          user_code: DEVICE_CODE,
          verification_uri: `${this.url}/device`,
          expires_in: 900,
          interval: 1,
        },
      ];
    return this.allowed
      ? [
          200,
          { access_token: token(), refresh_token: "again", expires_in: 3600 },
        ]
      : [400, { error: "authorization_pending" }];
  }

  private answer(url: string): [number, unknown] {
    if (url.endsWith("/deviceauth/usercode"))
      return [
        200,
        { device_auth_id: "device-1", user_code: DEVICE_CODE, interval: "1" },
      ];
    if (url.endsWith("/deviceauth/token"))
      return this.allowed
        ? [
            200,
            {
              authorization_code: "granted",
              code_challenge: "challenge",
              code_verifier: "verifier",
            },
          ]
        : [403, { error: "authorization_pending" }];
    if (url.endsWith("/oauth/token"))
      return [
        200,
        {
          id_token: token(),
          access_token: token(),
          refresh_token: "again",
          expires_in: 3600,
        },
      ];
    if (url.endsWith("/wham/accounts/check"))
      return [
        200,
        {
          accounts: [
            {
              id: "account-1",
              workspace_backend_origin: "https://chatgpt.com",
              account_routing_override: "NO_CONSTRAINT",
            },
          ],
        },
      ];
    return [404, {}];
  }

  close() {
    this.server.closeAllConnections();
    this.server.close();
  }
}
