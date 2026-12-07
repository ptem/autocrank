{
  description = "Math research workspace (Python / SymPy / mpmath)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    autocrank.url = "github:ptem/autocrank";
  };

  outputs = { self, nixpkgs, autocrank }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" "x86_64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
    in
    {
      devShells = forAllSystems (system: {
        default = autocrank.lib.mkResearchShell {
          inherit system;
          tools = [ "python" "sympy" "mpmath" "numpy" ];
          # Add any nixpkgs packages here (e.g. pkgs.texliveMedium, pkgs.typst):
          extraPackages = pkgs: [ ];
        };
      });
    };
}
