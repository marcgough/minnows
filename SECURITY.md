# Security policy

MINNOWS can run a small SSH and file server on your PC (Computer Access), so
security reports are taken seriously and answered first.

## Reporting a problem

Please report security problems privately, not in a public issue:

- Use GitHub's **Report a vulnerability** button on the Security tab of
  <https://github.com/marcgough/minnows>, or
- email <bugs@minnows.dev> with "Security" in the subject.

Say what you found, how to reproduce it, and what someone could do with it.
You'll get a reply within a week. Please give a reasonable time for a fix
before talking about it publicly; you'll be credited unless you'd rather not be.

## What counts

Anything that lets the Muse website, a remote connection or another program:

- read, change or delete files outside the folders you shared, or change files
  in a folder shared as read only;
- run a program that is not on your command list, or with arguments you did not
  see and approve;
- answer an approval without a click on your PC, or take a screenshot without
  your permission;
- reach the app's own settings, or change the allowed keys, folders or commands;
- connect from outside your Tailscale network or without an allowed key.

## Supported versions

Only the latest release gets security fixes.
