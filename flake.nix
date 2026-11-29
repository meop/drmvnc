{
  description = "drmvnc: a VNC server for the physical screen, below any desktop session";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  # LibVNCServer comes from a submodule
  inputs.self.submodules = true;

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        drmvnc = pkgs.rustPlatform.buildRustPackage {
          pname = "drmvnc";
          version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
          src = self;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [ cmake nasm pkg-config rustPlatform.bindgenHook addDriverRunpath ];
          buildInputs = with pkgs; [ libdrm libGL libglvnd libseccomp libcap ];
          # cmake is for LibVNCServer's build script, not a project of its own here
          dontUseCmakeConfigure = true;
          # libdrmtap loads EGL and GLES at runtime: from the graphics driver NixOS puts in /run/opengl-driver
          postFixup = ''
            addDriverRunpath $out/bin/drmvnc
          '';
          meta = {
            description = "VNC server for the physical screen, below any desktop session";
            homepage = "https://github.com/meop/drmvnc";
            license = with pkgs.lib.licenses; [ mit gpl2Plus ];
            platforms = systems;
            mainProgram = "drmvnc";
          };
        };
        default = drmvnc;
      });

      nixosModules.default = { config, lib, pkgs, ... }:
        let
          cfg = config.services.drmvnc;
        in
        {
          options.services.drmvnc = {
            enable = lib.mkEnableOption "drmvnc, VNC for the physical screen";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.drmvnc;
              description = "The drmvnc package.";
            };
            port = lib.mkOption {
              type = lib.types.port;
              default = 5900;
              description = "VNC port.";
            };
            passwordFile = lib.mkOption {
              type = lib.types.nullOr lib.types.path;
              default = null;
              description = "File whose first line is the VNC password, readable by root. Without one, anyone who can reach the port gets the screen.";
            };
            sharing = lib.mkOption {
              type = lib.types.enum [ "client" "client-refuse" "takeover" "shared" "single" ];
              default = "client";
              description = "What a new viewer does while another is connected.";
            };
            web = lib.mkOption {
              type = lib.types.bool;
              default = true;
              description = "Serve noVNC on HTTP port 5800, for viewers in a browser.";
            };
            openFirewall = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = "Open the VNC port in the firewall.";
            };
          };

          config = lib.mkIf cfg.enable {
            boot.kernelModules = [ "uinput" ];
            hardware.graphics.enable = lib.mkDefault true;
            networking.firewall.allowedTCPPorts = lib.mkIf cfg.openFirewall ([ cfg.port ] ++ lib.optional cfg.web 5800);
            systemd.services.drmvnc = {
              description = "drmvnc: VNC server for the physical screen";
              documentation = [ "https://github.com/meop/drmvnc" ];
              wantedBy = [ "multi-user.target" ];
              after = [ "systemd-modules-load.service" "network.target" ];
              wants = [ "systemd-modules-load.service" ];
              serviceConfig = {
                Type = "exec";
                ExecStart = lib.escapeShellArgs ([ (lib.getExe cfg.package) "--port" (toString cfg.port) "--sharing" cfg.sharing ]
                  ++ lib.optionals (cfg.passwordFile != null) [ "--password-file" (toString cfg.passwordFile) ]
                  ++ lib.optional cfg.web "--web");
                Restart = "on-failure";
                RestartSec = 2;
                # the graphics driver's shader cache, where the read-only system leaves it room
                CacheDirectory = "drmvnc";
                Environment = [ "XDG_CACHE_HOME=/var/cache/drmvnc" ];
                NoNewPrivileges = true;
                ProtectHome = true;
                ProtectSystem = "strict";
                ProtectKernelTunables = true;
                ProtectControlGroups = true;
                PrivateTmp = true;
                RestrictAddressFamilies = [ "AF_UNIX" "AF_INET" "AF_INET6" "AF_NETLINK" ];
                DevicePolicy = "closed";
                DeviceAllow = [ "char-drm rw" "/dev/uinput rw" "char-fb r" ];
              };
            };
          };
        };
    };
}
