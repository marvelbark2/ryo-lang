# Mail Service

Ryo ships a native mail system wired through the same `config` primitive as databases and caches. One declaration gives you outgoing send, incoming webhooks, multiple named mailers, and a test-friendly in-memory transport — all with the same surface.

```ryo
config mail {
  from: "noreply@example.com"
  transport: "memory"
}

server {
  post "/signup" body: Signup {
    mail.send({
      to: body.email,
      subject: "Welcome",
      text: "Thanks for signing up."
    })
    return json({ ok: true })
  }
}
```

---

## Config shape

```ryo
config mail [<name>] {
  from: "..."                      // required
  from_name: "..."                 // optional, becomes the display name
  reply_to: "..."                  // optional
  transport: "smtp" | "memory" | "log"  // default "smtp"

  smtp {                           // required when transport = "smtp"
    host: env("SMTP_HOST")
    port: to_number(env("SMTP_PORT", "587"))
    username: secret("SMTP_USER")
    password: secret("SMTP_PASS")
    encryption: "starttls" | "tls" | "none"
  }

  incoming <source_name> { ... }   // optional, repeatable
}
```

Omit `<name>` for the default mailer (reachable as `mail.send(...)`). Named mailers live under `mail.<name>`: `mail.billing.send(...)`.

---

## Transports

| Transport | What it does                                                                          | Use when                 |
| --------- | ------------------------------------------------------------------------------------- | ------------------------ |
| `smtp`    | Real delivery through the configured SMTP server.                                     | Production.              |
| `memory`  | Captures messages in an in-memory log — nothing leaves the process.                   | Tests, local dev.        |
| `log`     | Prints the message to stderr.                                                          | Debugging, dry-runs.     |

Switch transports via env:

```ryo
config mail {
  from: "noreply@example.com"
  transport: env("MAIL_TRANSPORT", "memory")
}
```

---

## Sending

```ryo
mail.send({
  to: "user@example.com",          // string or [string]
  cc: "boss@example.com",          // optional
  bcc: ["audit@example.com"],      // optional
  subject: "Hello",
  text: "Plain-text body.",
  html: "<h1>HTML body</h1>",      // optional
  reply_to: "support@example.com"  // optional; overrides config default
})
```

`text` and `html` may be combined — clients choose whichever part they can render. `html` can also be an `html { ... }` block result:

```ryo
fn Invoice(amount) {
  return html {
    <h1>Invoice</h1>
    <p>Amount: ${amount}</p>
  }
}

mail.billing.send({
  to: "customer@example.com",
  subject: "Your invoice",
  html: Invoice(99)
})
```

### Explicit default alias

`mail.default.send(...)` is equivalent to `mail.send(...)` — useful when you want to mirror the named-mailer style.

---

## Sent log (memory transport)

When `transport: "memory"`, every send appends to an in-memory log:

```ryo
get "/sent" {
  let msgs = mail.sent                   // [message, ...]
  return json({ count: msgs.len(), messages: msgs })
}

post "/sent/clear" {
  mail.clear_sent()
  return json({ cleared: true })
}
```

Message shape: `{ to, from, subject, text, html, sent_at, ... }`.

---

## Incoming Mail

Declare inbound sources under `incoming <name> { }` — each one becomes a mini-inbox.

```ryo
config mail {
  from: "noreply@example.com"
  transport: "memory"

  incoming support {
    mode: "webhook"
    path: "/_mail/support"
    emit: "SupportMailReceived"
  }
}
```

### Webhook mode

The runtime exposes `POST /_mail/support` automatically. When an HTTP provider (Mailgun, Postmark, SES, etc.) posts to that path, the payload is parsed and:

1. An event (`SupportMailReceived` in the example) is emitted.
2. The message is appended to the source's queue for later polling.

Optional signature verification:

```ryo
incoming returns {
  mode: "webhook"
  path: "/_mail/returns"
  emit: "ReturnMailReceived"
  secret: "my-webhook-secret"          // HMAC secret
  signature_header: "x-signature"      // header to validate
}
```

### Consuming incoming mail

```ryo
event SupportMailReceived {
  source: string
  body: string

  on (ev) {
    print($"[support] from source={ev.source}")
  }
}

server {
  get "/incoming/support" {
    let msgs = mail.incoming.support.fetch()   // [message, ...], drains
    return json({ count: msgs.len(), messages: msgs })
  }
}
```

### Injecting test messages

For tests and local dev, simulate an inbound webhook without an external service:

```ryo
post "/test-inject" {
  mail.incoming.support.inject({
    from: "customer@example.com",
    subject: "I need help",
    body: "My order never arrived."
  })
  return json({ injected: true })
}
```

> **Not yet shipped:** IMAP/POP3 inbound (`mode: "imap"`) is declared but not implemented. Webhook mode works end-to-end.

---

## Full round-trip example

```ryo
get "/demo-roundtrip" {
  mail.incoming.support.inject({
    from: "alice@example.com",
    subject: "Billing question",
    body: "Why was I charged twice?"
  })

  let inbox = mail.incoming.support.fetch()
  for msg in inbox {
    mail.send({
      to: msg.from,
      subject: $"Re: {msg.subject}",
      text: "We'll get back to you within 24h."
    })
  }

  return json({
    received: inbox.len(),
    replied: mail.sent.len(),
    messages: mail.sent
  })
}
```

---

## API Summary

| Call                                  | Description                                              |
| ------------------------------------- | -------------------------------------------------------- |
| `mail.send({...})`                    | Send through the default mailer.                         |
| `mail.<name>.send({...})`             | Send through a named mailer.                             |
| `mail.default.send({...})`            | Alias for `mail.send(...)`.                              |
| `mail.sent`                           | In-memory log (list) — memory transport only.            |
| `mail.clear_sent()`                   | Clear the in-memory log.                                 |
| `mail.incoming.<source>.fetch()`      | Drain queued inbound messages.                           |
| `mail.incoming.<source>.inject(msg)`  | Inject a simulated inbound message (tests / dev).         |

---

## Related docs

- [Config Services](15-config-services.md)
- [`ryo_test_files/config_mail_test.ryo`](../ryo_test_files/config_mail_test.ryo)
- [`spec/16-mail-service-spec.md`](../spec/16-mail-service-spec.md)
