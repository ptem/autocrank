{
  description = "Hybrid math research workspace (Python + PARI/GP + Lean 4)";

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
          tools = [ "python" "sympy" "mpmath" "pari" "lean4" ];
          # Add any nixpkgs packages here (e.g. pkgs.sage, pkgs.texliveMedium, pkgs.typst):
          extraPackages = pkgs: [ ];
        };
      });
    };
}
