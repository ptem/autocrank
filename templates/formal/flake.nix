{
  description = "Formal Lean 4 math research workspace";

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
          tools = [ "lean4" "python" ];
          extraPackages = pkgs: [ ];
        };
      });
    };
}
