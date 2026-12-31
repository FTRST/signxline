# Keep a second copy of the master key

**Losing the KMS key can cost you every document.** Keep a copy of the
plain master key offline in a second secure place. Test recovery before
removing the online copy. Back up the wrapped file with the database and
blobs. A new master key cannot open an existing database.

Each server and worker asks the key management service (KMS) to unwrap
the master key at start. If that fails, startup stops before opening the
database. A running process keeps its key, so revoking access takes
effect at the next start. Health checks and version checks need no key.

## Choose one service

Use HTTPS. Plain HTTP is allowed only with a loopback IP address for
tests. Use the final URL. The client refuses redirects. Each call has a
ten-second timeout and up to three tries for connection failures, HTTP
429 or a server error.

### Vault or OpenBao

1. Enable Transit at `transit`. Create a symmetric key named `signxline`
   that supports associated data.
2. Give the operator a token with this policy. A server or worker only
   needs the second rule. Adjust the paths if you change the mount or key.

   ```hcl
   path "transit/encrypt/signxline" {
     capabilities = ["update"]
   }
   path "transit/decrypt/signxline" {
     capabilities = ["update"]
   }
   ```

3. Put the token in a file readable only by its owner. Arrange to renew
   or replace it before expiry. Add the following under `crypto` alongside
   the current plain key setting.

   ```yaml
   kms:
     vault:
       url: https://vault.example.com:8200
       mount: transit
       key: signxline
       token_file: /run/secrets/vault-token
       # ca_file: /etc/signxline/ca.pem
       # namespace: team
   ```

   The default mount is `transit`. Use `ca_file` for a private CA in PEM
   format and `namespace` if your service requires one.

### AWS KMS

**AWS itself is untested.** Our tests use a local implementation of the
request and response formats.

1. Create a symmetric encryption key. Use its key ARN and region below.
2. Allow the operator `kms:Encrypt` and `kms:Decrypt` on that key in the
   key policy and any required IAM policy. The server and worker only
   need `kms:Decrypt`. To narrow the policy, require
   `kms:EncryptionContext:purpose` to equal `signxline-master-key`.
3. Supply credentials through the AWS environment variables, web
   identity, a container role or an instance role. No S3 access is needed.
4. Add this under `crypto` alongside the current plain key setting.
   Set `endpoint` only to use a different trusted KMS endpoint.

   ```yaml
   kms:
     aws:
       region: eu-central-1
       key_id: arn:aws:kms:eu-central-1:123456789012:key/REPLACE-ME
   ```

## Switch on

Run as the file owner in a private directory. For an existing instance,
leave `master_key_file` or `master_key` in place for this command.

```sh
signxline --config server.yaml keys wrap-master --out /etc/signxline/master.wrapped
```

For a **new, empty instance only**, you can instead configure just the
KMS and generate a key without printing it.

```sh
signxline --config server.yaml keys generate-master --wrapped /etc/signxline/master.wrapped
```

This leaves no plain backup. If you need one, generate the plain key
offline and use `wrap-master` instead. Both commands decrypt and compare
the result before creating the file. Neither overwrites a file. On Unix
the mode is 0600.

1. Keep the `kms` section. Remove both plain key settings, including any
   environment overrides. Add this under `crypto` at the same level as `kms`.

   ```yaml
   wrapped_master_key_file: /etc/signxline/master.wrapped
   ```

2. Give each server and worker its own readable copy and KMS access.
   Restart and check startup. The database still checks the master key ID.
   No documents or account keys need changing.

## Switch back

Restore the same plain key from offline storage in a private file. Remove
`wrapped_master_key_file` and `kms`, set `crypto.master_key_file` to the
plain file and restart each process. Keep the KMS key available until
you have checked recovery.

## Rotate the KMS key

Rotate the key material at the service under the same key name or ARN.
Keep the previous version available for decryption. With the wrapped
configuration and operator access, run once on a writable copy.

```sh
signxline --config server.yaml keys rewrap-master
```

This decrypts, encrypts again and checks the result before replacing
the file. Both operations bind the purpose and master key ID. Distribute
the new file, restart and check each process. Keep old versions as long
as backups need them. To change service or key name, use the offline
plain key and repeat the switch with a new output file.
