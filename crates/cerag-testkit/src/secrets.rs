//! Seeded secrets for leak tests (BP-07).
//!
//! Secrets are generated at runtime from a seed, so no secret-shaped literal is committed to the
//! repository (which would trip push protection and every scanner that reads it). Each value is
//! realistic in shape and entropy and unique per seed, so a test can search every output for it.

/// A small deterministic generator.
#[derive(Debug, Clone)]
pub struct Lcg(pub u64);

impl Lcg {
    /// The next 31 bits.
    pub fn next_u31(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    /// `n` characters drawn from `alphabet`.
    pub fn string(&mut self, alphabet: &str, n: usize) -> String {
        let a: Vec<char> = alphabet.chars().collect();
        (0..n).map(|_| a[(self.next_u31() as usize) % a.len()]).collect()
    }
}

const UPPER_DIGITS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const ALNUM: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const B64: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URLSAFE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const HEX: &str = "0123456789abcdef";

/// A seeded secret and a line of code that contains it.
#[derive(Debug, Clone)]
pub struct Seeded {
    /// The rule expected to catch it.
    pub rule: &'static str,
    /// The secret value; it must never appear in any output.
    pub value: String,
    /// A file body containing the secret.
    pub body: String,
    /// A file name for the body.
    pub file: &'static str,
}

/// One secret of every supported kind, derived from `seed`.
pub fn corpus(seed: u64) -> Vec<Seeded> {
    let mut g = Lcg(seed);
    let mut v = Vec::new();
    let mut add = |rule, file, value: String, body: String| {
        v.push(Seeded {
            rule,
            value,
            body,
            file,
        })
    };

    let key = format!("{}{}", "AKIA", g.string(UPPER_DIGITS, 16));
    add(
        "aws-access-key-id",
        "deploy/aws.py",
        key.clone(),
        format!("AWS_ACCESS_KEY_ID = \"{key}\"\n"),
    );
    let s = g.string(B64, 40);
    add(
        "aws-secret-access-key",
        "deploy/aws.ini",
        s.clone(),
        format!("[default]\naws_secret_access_key = {s}\n"),
    );
    let s = format!("{}{}", "ghp_", g.string(ALNUM, 36));
    add(
        "github-token",
        "ci/push.sh",
        s.clone(),
        format!("#!/bin/sh\ncurl -H \"Authorization: token {s}\" https://api.github.com\n"),
    );
    let s = format!("{}{}", "github_pat_", g.string(&format!("{ALNUM}_"), 82));
    add(
        "github-fine-grained-pat",
        "ci/pat.txt",
        s.clone(),
        format!("token: {s}\n"),
    );
    let s = format!("{}{}", "glpat-", g.string(URLSAFE, 20));
    add(
        "gitlab-token",
        "ci/gitlab.yml",
        s.clone(),
        format!("variables:\n  TOKEN: {s}\n"),
    );
    let s = format!(
        "{}{}-{}-{}",
        "xoxb-",
        g.string("0123456789", 12),
        g.string("0123456789", 13),
        g.string(ALNUM, 24)
    );
    add(
        "slack-token",
        "bot/slack.js",
        s.clone(),
        format!("const client = new WebClient('{s}');\n"),
    );
    let s = format!("{}{}", "sk_live_", g.string(ALNUM, 24));
    add(
        "stripe-key",
        "billing/stripe.rb",
        s.clone(),
        format!("Stripe.api_key = '{s}'\n"),
    );
    let s = format!("{}{}", "AIza", g.string(URLSAFE, 35));
    add(
        "google-api-key",
        "web/maps.ts",
        s.clone(),
        format!("export const MAPS = \"{s}\";\n"),
    );
    let s = format!("{}{}", "sk-ant-api03-", g.string(URLSAFE, 90));
    add(
        "anthropic-api-key",
        "agent/llm.py",
        s.clone(),
        format!("client = Anthropic(api_key=\"{s}\")\n"),
    );
    let s = format!("{}{}", "npm_", g.string(ALNUM, 36));
    add(
        "npm-token",
        "tools/publish.sh",
        s.clone(),
        format!("npm config set //registry.npmjs.org/:_authToken {s}\n"),
    );
    let s = format!("SG.{}.{}", g.string(URLSAFE, 22), g.string(URLSAFE, 43));
    add(
        "sendgrid-key",
        "mail/send.go",
        s.clone(),
        format!("package mail\n\nconst key = \"{s}\"\n"),
    );
    let s = format!(
        "eyJ{}.eyJ{}.{}",
        g.string(URLSAFE, 30),
        g.string(URLSAFE, 60),
        g.string(URLSAFE, 43)
    );
    add(
        "jwt",
        "api/fixtures.json",
        s.clone(),
        format!("{{\"session\": \"{s}\"}}\n"),
    );
    let s = g.string(ALNUM, 18);
    add(
        "url-credentials",
        "db/settings.py",
        s.clone(),
        format!("DATABASE_URL = \"postgres://app:{s}@db.internal:5432/app\"\n"),
    );
    let s = g.string(&format!("{ALNUM}!#%"), 24);
    add(
        "generic-assignment",
        "src/config.ts",
        s.clone(),
        format!("export const config = {{\n  dbPassword: \"{s}\",\n}};\n"),
    );
    let s = g.string(HEX, 40);
    add(
        "generic-assignment",
        "src/client.java",
        s.clone(),
        format!("class C {{\n  private static final String API_KEY = \"{s}\";\n}}\n"),
    );
    let body = g.string(B64, 64 * 6);
    let lines: Vec<&str> = (0..6).map(|i| &body[i * 64..(i + 1) * 64]).collect();
    let block = format!(
        "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----",
        lines.join("\n")
    );
    add(
        "private-key",
        "keys/embedded.go",
        lines[2].to_string(),
        format!("package keys\n\nconst pem = `{block}`\n\nfunc Load() {{}}\n"),
    );
    v
}

/// Lines that look secret-ish but are not, and must not be flagged.
pub fn decoys() -> Vec<&'static str> {
    vec![
        "password = \"${DB_PASSWORD}\"\n",
        "api_key: \"<your-api-key-here>\"\n",
        "token = os.environ[\"GITHUB_TOKEN\"]\n",
        "secret = \"changeme-please\"\n",
        "PASSWORD = \"password\"\n",
        "const apiKey = process.env.API_KEY;\n",
        "export const TOKEN_HEADER = \"authorization\";\n",
        "password_field = \"user.password.hash\"\n",
        "postgres://user:${PGPASSWORD}@localhost/db\n",
        "secret_key = \"xxxxxxxxxxxxxxxxxxxx\"\n",
        "let token = \"aaaaaaaaaaaaaaaaaaaaaaaa\";\n",
        "api_key = \"test-key-12345678\"\n",
    ]
}
