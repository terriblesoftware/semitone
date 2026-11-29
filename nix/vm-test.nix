# Boots a NixOS VM with `services.semitone` and a local PostgreSQL, then
# exercises the deployed service over HTTP like a browser would.
{ pkgs, module }:

pkgs.testers.runNixOSTest {
  name = "semitone";

  nodes.machine = {
    imports = [ module ];
    services.semitone = {
      enable = true;
      publicUrl = "http://localhost:8080";
      registration = "invite-only";
    };
    environment.systemPackages = [ pkgs.curl ];
  };

  testScript = ''
    machine.wait_for_unit("semitone.service")
    machine.wait_for_open_port(8080)

    machine.succeed("curl --fail --silent http://localhost:8080/healthz")

    # Same-origin form posts, as a browser would send them.
    post = (
        "curl --silent --output /dev/null --write-out '%{http_code}' "
        "--cookie-jar /tmp/jar --cookie /tmp/jar "
        "-H 'Sec-Fetch-Site: same-origin' -H 'Origin: http://localhost:8080' "
    )

    # The first account founds the instance even though registration is
    # invite-only, and becomes its admin.
    status = machine.succeed(
        post + "-d 'username=founder&email=&password=correct+horse&password_confirm=correct+horse&invite=' "
        "http://localhost:8080/register"
    )
    assert status == "303", f"founder registration returned {status}"

    admin = machine.succeed("curl --fail --silent --cookie /tmp/jar http://localhost:8080/admin")
    assert "@founder" in admin, "founder can reach the admin page"

    # A second, uninvited registration is refused.
    status = machine.succeed(
        "curl --silent --output /dev/null --write-out '%{http_code}' "
        "-H 'Sec-Fetch-Site: same-origin' "
        "-d 'username=uninvited&email=&password=correct+horse&password_confirm=correct+horse&invite=' "
        "http://localhost:8080/register"
    )
    assert status == "422", f"uninvited registration returned {status}"

    # Cross-site form posts are rejected outright.
    status = machine.succeed(
        "curl --silent --output /dev/null --write-out '%{http_code}' "
        "-H 'Sec-Fetch-Site: cross-site' -H 'Origin: https://evil.example' "
        "-d 'username=mallory' http://localhost:8080/register"
    )
    assert status == "403", f"cross-site post returned {status}"

    # Restarting keeps data (migrations are idempotent).
    machine.systemctl("restart semitone.service")
    machine.wait_for_open_port(8080)
    machine.succeed("curl --fail --silent http://localhost:8080/user/founder")
  '';
}
