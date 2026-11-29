# Image with the original ansible-lint (Python) and the Rust port side by side.
# Build context: the repository root (see README.md).
#
#   docker build -f tests/docker/Dockerfile -t ansible-lint-compare .

FROM rust:1.89-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY data ./data
RUN cargo build --release --locked

FROM python:3.13-slim-bookworm
ENV DEBIAN_FRONTEND=noninteractive \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    VIRTUAL_ENV=/opt/venv \
    PATH=/opt/venv/bin:$PATH \
    NO_COLOR=1
RUN apt-get update \
 && apt-get install -y --no-install-recommends git rsync openssh-client sshpass diffutils findutils ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && git config --system --add safe.directory '*'
RUN python -m venv /opt/venv \
 && pip install --no-cache-dir \
      ansible-lint==26.11.1 \
      ansible-core==2.22.0 \
      ansible-compat==26.11.0 \
      ruamel.yaml==0.19.1 \
      yamllint==1.38.0 \
      black==26.10.1 \
      jsonschema==4.26.0 \
      jinja2==3.1.6 \
      pyyaml==6.0.4 \
      wcmatch==12.0.4 \
      filelock==4.2.12
COPY --from=build /src/target/release/ansible-lint /usr/local/bin/ansible-lint-rs
COPY tests/docker/compare.sh /usr/local/bin/compare.sh
RUN chmod +x /usr/local/bin/compare.sh
WORKDIR /work
CMD ["bash"]
