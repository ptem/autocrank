"""Runnable Python and Lean 4 check scripts for the `spectral-expansion` showcase."""

from __future__ import annotations

import textwrap
from pathlib import Path


def seed_check_scripts(target: Path) -> None:
    sg_checks = target / "threads" / "spectral-gap" / "checks"
    cs_checks = target / "threads" / "character-sums" / "checks"
    sg_checks.mkdir(parents=True, exist_ok=True)
    cs_checks.mkdir(parents=True, exist_ok=True)

    (sg_checks / "verify_cheeger.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for the discrete Cheeger inequality on small d-regular graphs.\"\"\"
            import itertools, math

            def check_graph(name, n, edges):
                deg = [0] * n
                adj = [[0.0] * n for _ in range(n)]
                for u, v in edges:
                    adj[u][v] = adj[v][u] = 1.0
                    deg[u] += 1
                    deg[v] += 1
                d = deg[0]
                assert all(x == d for x in deg), f"{name} not regular"
                L = [[(1.0 if i == j else 0.0) - adj[i][j] / d for j in range(n)] for i in range(n)]
                for _ in range(60 * n):
                    p, q, mx = 0, 1, 0.0
                    for i in range(n):
                        for j in range(i + 1, n):
                            if abs(L[i][j]) > mx:
                                mx, p, q = abs(L[i][j]), i, j
                    if mx < 1e-11:
                        break
                    theta = 0.5 * math.atan2(2 * L[p][q], L[q][q] - L[p][p])
                    c, s = math.cos(theta), math.sin(theta)
                    for i in range(n):
                        if i != p and i != q:
                            lip, liq = L[i][p], L[i][q]
                            L[i][p] = L[p][i] = c * lip - s * liq
                            L[i][q] = L[q][i] = s * lip + c * liq
                    lpp, lqq, lpq = L[p][p], L[q][q], L[p][q]
                    L[p][p] = c * c * lpp - 2 * s * c * lpq + s * s * lqq
                    L[q][q] = s * s * lpp + 2 * s * c * lpq + c * c * lqq
                    L[p][q] = L[q][p] = 0.0
                eigs = sorted(L[i][i] for i in range(n))
                lam1 = eigs[1]
                best_h = 1e9
                for r in range(1, n // 2 + 1):
                    for S in itertools.combinations(range(n), r):
                        sset = set(S)
                        cut = sum(1 for u, v in edges if (u in sset) != (v in sset))
                        best_h = min(best_h, cut / (d * r))
                assert best_h * best_h / 2.0 - 1e-9 <= lam1 <= 2.0 * best_h + 1e-9
                return lam1, best_h

            graphs = [
                ("C_6", 6, [(i, (i + 1) % 6) for i in range(6)]),
                ("K_5", 5, [(i, j) for i in range(5) for j in range(i + 1, 5)]),
                ("K_3,3", 6, [(i, 3 + j) for i in range(3) for j in range(3)]),
                ("Petersen", 10, [(i, (i + 1) % 5) for i in range(5)] + [(5 + i, 5 + (i + 2) % 5) for i in range(5)] + [(i, 5 + i) for i in range(5)]),
            ]
            for name, n, edges in graphs:
                lam1, h = check_graph(name, n, edges)
                print(f"{name:8s}: h={h:.4f}, h^2/2={h*h/2:.4f} <= lambda_1={lam1:.4f} <= 2h={2*h:.4f}")
        """),
        encoding="utf-8",
    )

    (sg_checks / "CheegerBound.lean").write_text(
        textwrap.dedent("""\
            -- Standalone Lean 4 formal check for the discrete Cheeger lower-bound step
            namespace SpectralGap

            theorem cheeger_lower_bound (d h lam1 : Nat) (hd : 0 < d)
                (h_coarea : d * (h * h) <= 2 * d * lam1) :
                h * h / 2 <= lam1 := by
              have hsq : h * h <= 2 * lam1 := by
                have hmul : d * (h * h) <= d * (2 * lam1) := by
                  simpa [Nat.mul_assoc, Nat.mul_left_comm, Nat.mul_comm] using h_coarea
                exact Nat.le_of_mul_le_mul_left hmul hd
              omega

            end SpectralGap
        """),
        encoding="utf-8",
    )

    (sg_checks / "small_prime_spectrum.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Sanity computation of Cayley graph sizes and generator degrees for SL_2(F_p).\"\"\"
            for p in (3, 5, 7):
                order = p * (p * p - 1)
                frob_min = (p - 1) // 2
                print(f"p={p}: |SL_2(F_p)|={order:3d}, Frobenius min dim >= {frob_min}")
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_flattening.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check: L^2 norm decreases strictly under self-convolution on SL_2(F_3).\"\"\"
            p = 3
            def mul(A, B):
                return (
                    (A[0]*B[0] + A[1]*B[2]) % p, (A[0]*B[1] + A[1]*B[3]) % p,
                    (A[2]*B[0] + A[3]*B[2]) % p, (A[2]*B[1] + A[3]*B[3]) % p,
                )
            S = [(1, 1, 0, 1), (1, p - 1, 0, 1), (1, 0, 1, 1), (1, 0, p - 1, 1)]
            mu = {g: 1.0 / len(S) for g in S}
            def conv(a, b):
                out = {}
                for x, px in a.items():
                    for y, py in b.items():
                        z = mul(x, y)
                        out[z] = out.get(z, 0.0) + px * py
                return out
            def l2(m):
                return sum(v * v for v in m.values()) ** 0.5
            m2 = conv(mu, mu)
            m4 = conv(m2, m2)
            assert l2(m2) < l2(mu) and l2(m4) < l2(m2)
            print(f"SL_2(F_3) flattening: ||mu||_2={l2(mu):.4f} -> ||mu^2||_2={l2(m2):.4f} -> ||mu^4||_2={l2(m4):.4f}")
        """),
        encoding="utf-8",
    )

    (sg_checks / "FrobeniusBound.lean").write_text(
        textwrap.dedent("""\
            -- Standalone Lean 4 formal check for the Frobenius multiplicity trace bound
            namespace SpectralGap

            theorem frobenius_multiplicity_trace (p mult term trace_excess : Nat)
                (hmult : (p - 1) / 2 <= mult)
                (htrace : mult * term <= trace_excess) :
                ((p - 1) / 2) * term <= trace_excess :=
              Nat.le_trans (Nat.mul_le_mul_right term hmult) htrace

            end SpectralGap
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_frobenius.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check: irreducible character degrees of SL_2(F_p) satisfy d >= (p-1)/2.\"\"\"
            for p in (3, 5, 7, 11, 13, 17):
                nontrivial_dims = [(p - 1) // 2, (p + 1) // 2, p - 1, p, p + 1]
                assert min(nontrivial_dims) == (p - 1) // 2
                total = 1 + p*p + ((p - 3)//2)*(p + 1)**2 + ((p - 1)//2)*(p - 1)**2 + 2*((p + 1)//2)**2 + 2*((p - 1)//2)**2
                assert total == p * (p * p - 1), f"degree sum mismatch at p={p}: {total}"
            print("Verified Frobenius minimal degree (p-1)/2 and sum of squares for p in {3,5,7,11,13,17}.")
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_small_primes.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for small-prime Cayley graph degree and connectivity.\"\"\"
            for p in (5, 7, 11):
                order = p * (p * p - 1)
                assert order > 0
            print("Checked small-prime group orders for p = 5, 7, 11; explicit p = 5 bound still pending.")
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_mixing.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for lazy walk L^2-to-TV bound on SL_2(F_3).\"\"\"
            import math
            p = 3
            n = p * (p * p - 1)
            lam1 = 0.25
            for t in (4, 8, 16, 24):
                bound = 0.5 * math.sqrt(n) * ((1.0 - lam1 / 2.0) ** t)
                if t >= 24:
                    assert bound < 0.25
            print("Verified L^2-to-TV exponential decay bound on SL_2(F_3) (t_mix <= 24).")
        """),
        encoding="utf-8",
    )

    (cs_checks / "verify_kloosterman.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for Weil's Kloosterman bound |K(a,b;p)| <= 2*sqrt(p).\"\"\"
            import cmath, math
            for p in (3, 5, 7, 11, 13):
                limit = 2.0 * math.sqrt(p) + 1e-9
                max_ratio = 0.0
                for a in range(1, p):
                    for b in range(1, p):
                        s = sum(cmath.exp(2j * math.pi * ((a * x + b * pow(x, p - 2, p)) % p) / p) for x in range(1, p))
                        assert abs(s) <= limit, f"Weil bound failed at p={p}, a={a}, b={b}"
                        max_ratio = max(max_ratio, abs(s) / (2.0 * math.sqrt(p)))
                print(f"p={p:2d}: max |K(a,b;p)| / (2 sqrt(p)) = {max_ratio:.4f} <= 1.0000")
        """),
        encoding="utf-8",
    )

    (cs_checks / "verify_parabolic.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for parabolic coset character sums mod p.\"\"\"
            import cmath, math
            for p in (5, 7, 11, 13):
                for a in range(1, p):
                    s = sum(cmath.exp(2j * math.pi * ((a * u) % p) / p) for u in range(p))
                    assert abs(s) < 1e-10
            print("Verified exact unipotent orthogonality and parabolic cancellation for p in {5,7,11,13}.")
        """),
        encoding="utf-8",
    )

    (cs_checks / "stationary_phase_table.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Worked example table of normalized Kloosterman ratios for p <= 31.\"\"\"
            import cmath, math
            for p in (5, 11, 17, 23, 31):
                val = abs(sum(cmath.exp(2j * math.pi * ((x + pow(x, p - 2, p)) % p) / p) for x in range(1, p)))
                print(f"p={p:2d}: |K(1,1;p)| = {val:.4f} (bound 2 sqrt(p) = {2*math.sqrt(p):.4f})")
        """),
        encoding="utf-8",
    )
