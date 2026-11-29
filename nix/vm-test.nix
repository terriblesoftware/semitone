# Boots a NixOS VM with `services.semitone` and a local PostgreSQL, then
# exercises the deployed service over HTTP like a browser would.
{ pkgs, module }:

pkgs.testers.runNixOSTest {
  name = "semitone";

  nodes.machine = {
    imports = [ module ];
    services.semitone = {
      enable = true;
      # Spotify only redirects to https or loopback IPs, never "localhost".
      publicUrl = "http://127.0.0.1:8080";
      registration = "invite-only";
      # Test-only secrets; real deployments keep these out of the store.
      secretKeyFile = pkgs.writeText "secret-key" "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=";
      spotify = {
        enable = true;
        clientId = "0123456789abcdef0123456789abcdef";
        clientSecretFile = pkgs.writeText "spotify-client-secret" "test-secret";
      };
      # Unreachable from the sandbox: lookups back off, the service carries on.
      musicbrainz.enable = true;
      metrics.enable = true;
    };
    environment.systemPackages = [ pkgs.curl ];
  };

  testScript = ''
    machine.wait_for_unit("semitone.service")
    machine.wait_for_open_port(8080)

    machine.succeed("curl --fail --silent http://127.0.0.1:8080/healthz")

    # Same-origin form posts, as a browser would send them.
    post = (
        "curl --silent --output /dev/null --write-out '%{http_code}' "
        "--cookie-jar /tmp/jar --cookie /tmp/jar "
        "-H 'Sec-Fetch-Site: same-origin' -H 'Origin: http://127.0.0.1:8080' "
    )

    # The first account founds the instance even though registration is
    # invite-only, and becomes its admin.
    status = machine.succeed(
        post + "-d 'username=founder&email=&password=correct+horse&password_confirm=correct+horse&invite=' "
        "http://127.0.0.1:8080/register"
    )
    assert status == "303", f"founder registration returned {status}"

    admin = machine.succeed("curl --fail --silent --cookie /tmp/jar http://127.0.0.1:8080/admin")
    assert "@founder" in admin, "founder can reach the admin page"
    assert "Jellyfin servers" in admin, "the secret key enables Jellyfin"

    # A second, uninvited registration is refused.
    status = machine.succeed(
        "curl --silent --output /dev/null --write-out '%{http_code}' "
        "-H 'Sec-Fetch-Site: same-origin' "
        "-d 'username=uninvited&email=&password=correct+horse&password_confirm=correct+horse&invite=' "
        "http://127.0.0.1:8080/register"
    )
    assert status == "422", f"uninvited registration returned {status}"

    # Cross-site form posts are rejected outright.
    status = machine.succeed(
        "curl --silent --output /dev/null --write-out '%{http_code}' "
        "-H 'Sec-Fetch-Site: cross-site' -H 'Origin: https://evil.example' "
        "-d 'username=mallory' http://127.0.0.1:8080/register"
    )
    assert status == "403", f"cross-site post returned {status}"

    # Spotify is configured from systemd credentials: the settings page offers
    # to connect, and authorizing redirects to Spotify with our callback.
    settings = machine.succeed("curl --fail --silent --cookie /tmp/jar http://127.0.0.1:8080/settings")
    assert "Connect Spotify" in settings, "Spotify is enabled"
    redirect = machine.succeed(
        "curl --silent --output /dev/null --write-out '%{redirect_url}' "
        "--cookie /tmp/jar --cookie-jar /tmp/jar http://127.0.0.1:8080/connections/spotify/authorize"
    )
    assert redirect.startswith("https://accounts.spotify.com/authorize?"), redirect
    assert "client_id=0123456789abcdef0123456789abcdef" in redirect, redirect
    assert "redirect_uri=http%3A%2F%2F127.0.0.1%3A8080%2Fconnections%2Fspotify%2Fcallback" in redirect, redirect

    # The catalog is browsable and searchable.
    machine.succeed("curl --fail --silent http://127.0.0.1:8080/edit/recent")
    machine.succeed("curl --fail --silent 'http://127.0.0.1:8080/search?q=goldberg'")
    machine.succeed("curl --fail --silent http://127.0.0.1:8080/edit/merges")

    # The ListenBrainz-compatible API answers (and refuses unknown tokens).
    valid = machine.succeed("curl --fail --silent 'http://127.0.0.1:8080/1/validate-token?token=nope'")
    assert '"valid":false' in valid, valid
    export = machine.succeed("curl --fail --silent --cookie /tmp/jar http://127.0.0.1:8080/settings/export/listens.csv")
    assert export.startswith("started_at,"), export

    # Metrics are served on their own private port, labelled by route template.
    metrics = machine.succeed("curl --fail --silent http://127.0.0.1:9464/metrics")
    assert 'semitone_http_requests_total{method="GET",route="/settings/export/{format}",status="200"}' in metrics, metrics
    machine.fail("curl --fail --silent http://127.0.0.1:8080/metrics")

    # Restarting keeps data (migrations are idempotent).
    machine.systemctl("restart semitone.service")
    machine.wait_for_open_port(8080)
    machine.succeed("curl --fail --silent http://127.0.0.1:8080/user/founder")
  '';
}
