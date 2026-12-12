{
  description = "Math research workspace (Python / SymPy / mpmath)";

  inputs = {
    autocrank.url = "github:ptem/autocrank";
    nixpkgs.follows = "autocrank/nixpkgs";
  };

  outputs = { self, nixpkgs, autocrank }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
    in
    {
      devShells = forAllSystems (system: {
        default = autocrank.lib.mkResearchShell {
          inherit system;
          pkgs = nixpkgs.legacyPackages.${system};
          tools = [ "python" "sympy" "mpmath" "numpy" ];
          # Add any nixpkgs packages here (e.g. pkgs.texliveMedium, pkgs.typst):
          extraPackages = pkgs: [ ];
        };
      });
    };
}
