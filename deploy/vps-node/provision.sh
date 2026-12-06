#!/usr/bin/env bash
# Cloud-Agnostic Standalone MeshBot VPS Provisioner
# Provisions an isolated <random-id>.meshbot.dev node with zero runtime dependency on the billing panel.
set -euo pipefail

PROVIDER="${1:-gcp}"        # gcp | hetzner | do | aws
TIER="${2:-starter-2gb}"    # starter-2gb ($20 tier) | pro-4gb ($29 tier)
NODE_ID="${3:-$(openssl rand -hex 3)}"
HOSTNAME="${NODE_ID}.meshbot.dev"
OWNER_TOKEN="mb_own_$(openssl rand -hex 24)"

case "$TIER" in
  starter-2gb)
    GCP_MACHINE="e2-small"     # 2 shared vCPU, 2 GB RAM (~$14.23/mo on-demand w/ 20GB disk)
    DO_SIZE="s-2vcpu-2gb"
    HETZNER_TYPE="cx22"        # 2 vCPU, 4 GB RAM (~€3.79/mo)
    AWS_TYPE="t3.small"        # 2 vCPU, 2 GB RAM
    DISK_GB=20
    CLI_CONCURRENCY=1
    ;;
  pro-4gb)
    GCP_MACHINE="e2-medium"    # 2 vCPU, 4 GB RAM (~$27.46/mo on-demand w/ 30GB disk)
    DO_SIZE="s-2vcpu-4gb"
    HETZNER_TYPE="cx32"
    AWS_TYPE="t3.medium"
    DISK_GB=30
    CLI_CONCURRENCY=3
    ;;
  *)
    echo "Unknown tier: $TIER (use starter-2gb or pro-4gb)" >&2
    exit 1
    ;;
esac

echo "Provisioning isolated MeshBot node:"
echo "  Provider:        $PROVIDER"
echo "  Tier:            $TIER (MESHBOT_CLI_CONCURRENCY=$CLI_CONCURRENCY)"
echo "  Domain:          https://$HOSTNAME"
echo "  Owner Token:     $OWNER_TOKEN"

case "$PROVIDER" in
  gcp)
    gcloud compute instances create "meshbot-${NODE_ID}" \
      --zone="${GCP_ZONE:-us-central1-a}" \
      --machine-type="$GCP_MACHINE" \
      --boot-disk-size="${DISK_GB}GB" \
      --boot-disk-type="pd-balanced" \
      --image-family="ubuntu-2404-lts-amd64" \
      --image-project="ubuntu-os-cloud" \
      --metadata="meshbot-node-id=${NODE_ID},meshbot-host=${HOSTNAME},meshbot-cli-concurrency=${CLI_CONCURRENCY}" \
      --metadata-from-file="user-data=$(dirname "$0")/cloud-init.yaml"
    ;;
  hetzner)
    hcloud server create \
      --name "meshbot-${NODE_ID}" \
      --type "$HETZNER_TYPE" \
      --image ubuntu-24.04 \
      --user-data-from-file "$(dirname "$0")/cloud-init.yaml"
    ;;
  do)
    doctl compute droplet create "meshbot-${NODE_ID}" \
      --region "${DO_REGION:-nyc3}" \
      --size "$DO_SIZE" \
      --image ubuntu-24-04-x64 \
      --user-data-file "$(dirname "$0")/cloud-init.yaml"
    ;;
  aws)
    echo "Run aws ec2 run-instances --instance-type $AWS_TYPE --user-data file://$(dirname "$0")/cloud-init.yaml"
    ;;
  *)
    echo "Unsupported provider: $PROVIDER" >&2
    exit 1
    ;;
esac
