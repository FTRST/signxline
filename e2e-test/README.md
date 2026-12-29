# End-to-end email signing test

Starts signxline on your machine with Docker, emails a sample contract through your own mail
account, and saves the signed result once you've signed it. Your main configuration task is to
set up the SMTP gateway, the mail server that signxline sends through. We assume a throwaway
Gmail account for this.

This is for trying signxline out, not for real contracts. The server answers only on `localhost`,
so **open the signing email in a browser on the machine running the test**. The link doesn't work
on a phone or on anyone else's computer.

## You need

- Docker 28 or later, with Compose
- Git, and Node 22.12 or later
- a phone for Google's verification codes
- `tar`, and port 8443 free

There are no packages to install. The server is pinned to release `v0.1.0-rc.2`.

## 1. Set up a throwaway Gmail account

Google changes these screens from time to time, and may show extra ones, so button names can
differ a little. Use a private browser window, so you don't mix this up with your own account.

### Create the account

1. Go to <https://accounts.google.com/signup>. If you land on a sign-in page instead, click
   **Create account**, then choose **Personal use**.
2. **Name:** enter any name, then click **Next**.
3. **Birthday and gender:** fill them in, then click **Next**.
4. **Gmail address:** pick a suggested address or create your own, such as
   `yourname.signtest@gmail.com`. Write it down.
5. **Password:** enter it twice and save it in your password manager.
6. **Phone number:** Google may offer or require this step. Add your number if asked.
7. Accept the terms. You're now signed in.

### Turn on 2-Step Verification

Google only offers app passwords to accounts that have this.

1. Go to <https://myaccount.google.com>.
2. Open **Security & sign-in**.
3. Under **How you sign in to Google**, select **Turn on 2-Step Verification**.
4. Follow the screens. If asked for a phone number, enter it, then type the code Google sends.
5. Check that the page now says 2-Step Verification is on.

### Create the app password

This is a 16-character password for one program. The test uses it instead of your account
password.

1. Go to <https://myaccount.google.com/apppasswords> and sign in again if asked.
2. In **App name**, type `signxline-test`.
3. Click **Create**.
4. Copy the 16 characters into your password manager **before closing the box**. Google won't
   show them again. Leave out the spaces when you type them later.

If the page says the setting isn't available, check that 2-Step Verification is on and uses more
than a security key. App passwords are also unavailable for work and school accounts, and with
Advanced Protection.

You don't need to change any setting inside Gmail.

## 2. Get the code

Set where to clone from. **Until the pull request that adds this test is merged**, it's only in
this fork:

```bash
GIT_URL=https://github.com/datalackey/signxline.git
GIT_BRANCH=e2e-test
```

**After it's merged**, use the official repository instead:

```bash
GIT_URL=https://github.com/occupysaas/signxline.git
GIT_BRANCH=main
```

Then clone, in the same terminal:

```bash
git clone --branch "$GIT_BRANCH" "$GIT_URL" ~/signxline-e2e-run
cd ~/signxline-e2e-run/e2e-test
```

Run all later commands in this folder.

If you've run this test before from another folder, run `node e2e.mjs down` there first. Its old
data doesn't work with a new copy.

## 3. Describe your mail server

```bash
cp mail.example.yaml mail.yaml
```

Edit `mail.yaml`:

```yaml
host: smtp.gmail.com
user: you@gmail.com
from: you@gmail.com
tls: starttls
```

Don't put the password in this file.

## 4. Run it

```bash
node e2e.mjs --config mail.yaml
```

The script:

1. asks for the app password, unless `SIGNXLINE_EMAIL__PASSWORD` is set
2. creates keys, passwords and a test certificate
3. starts signxline, PostgreSQL and Gotenberg
4. creates a test account and user, and API access for the scripts
5. asks for the signer's name and email address
6. sends [`contract.txt`](contract.txt) as a PDF, and waits

The first run downloads the images, which takes a few minutes.

## 5. Sign

Open the email whose subject starts `Please sign:`, on this machine. Your browser warns about the
certificate, because the test server made its own. Continue past the warning and sign.

The script then saves these in `e2e-test/signed-docs/` and exits:

- the signed contract
- the certificate of completion
- both combined in one PDF

Use these files. The download links in the completion email may fail in the browser, because of
the test certificate. Your PDF reader may also report the signer as not trusted.

## Send another

```bash
node e2e.mjs send
```

If you stop the script while it waits, it tells you the command that carries on:
`node e2e.mjs download <envelope id>`.

## Clean up

```bash
node e2e.mjs down
```

This removes the containers, the test database, documents and keys. It keeps `signed-docs/`.
Afterwards, remove the app password at <https://myaccount.google.com/apppasswords>, and delete
the Gmail account if you no longer want it.

The test runs as its own Compose project, `signxline-e2e`, so this doesn't touch a server you
started from [`examples/`](../examples/compose.yaml).

## Your password

The script writes it to no file, but Docker records it with the container. Anyone who can run
Docker on this machine can read it until you run `down`.

## If something fails

| Symptom | What to do |
|---|---|
| `535` in the server log | Check the user name and app password |
| `failed to lookup address information` | You changed networks: run `docker restart signxline-e2e-server-1` |
| No email | Check spam, then the log: `node e2e.mjs logs` |
| Link doesn't open | Open it on the machine running the test |
| Server not ready after switching folders | Remove the old data (below), then run again |

To remove data left by a copy you've deleted:

```bash
docker rm -f $(docker ps -aq --filter label=com.docker.compose.project=signxline-e2e)
docker volume rm signxline-e2e_data signxline-e2e_postgres
```
