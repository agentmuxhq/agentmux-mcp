# MeshBot Standalone VPS Deployment (`meshbot.dev`)

Each provisioned VPS (`<random-id>.meshbot.dev`) runs the exact same open-source `meshbot` Rust binary (`meshbot daemon --web --bind-all`) with **zero runtime dependency on any billing or SaaS control plane**.

## Tiers & Concurrency Defaults

| Tier | Spec | GCP On-Demand Cost | Default Heavy Concurrency |
| :--- | :--- | :--- | :--- |
| **Starter ($20/mo)** | 2 vCPU / 2 GB RAM + zram (`e2-small`) | ~$14.23/mo | `MESHBOT_CLI_CONCURRENCY=1` |
| **Pro ($29/mo)** | 2 vCPU / 4 GB RAM + zram (`e2-medium`) | ~$27.46/mo | `MESHBOT_CLI_CONCURRENCY=3` |

## Quick Self-Host with Docker

```bash
docker build -f deploy/vps-node/Dockerfile -t meshbot:latest .
docker run -d --name meshbot -p 127.0.0.1:4317:4317 \
  -v ~/.meshbot:/var/lib/meshbot \
  -e MESHBOT_OWNER_TOKEN="mb_own_replace_me" \
  meshbot:latest
```
