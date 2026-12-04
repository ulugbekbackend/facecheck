# syntax=docker/dockerfile:1

ARG OPENCV_VERSION=5.1.0

# ---------------------------------------------------------------------------
# Stage 1: OpenCV built from source (only the modules we need)
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS opencv
ARG OPENCV_VERSION
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates git cmake ninja-build build-essential pkg-config \
      libjpeg62-turbo-dev libpng-dev \
    && rm -rf /var/lib/apt/lists/*
RUN git clone --depth 1 --branch ${OPENCV_VERSION} https://github.com/opencv/opencv.git /src/opencv
WORKDIR /src/build
RUN cmake -G Ninja ../opencv \
      -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/opt/opencv \
      -DBUILD_LIST=core,imgproc,imgcodecs,dnn,objdetect \
      -DBUILD_SHARED_LIBS=ON -DOPENCV_GENERATE_PKGCONFIG=ON \
      -DWITH_JPEG=ON -DBUILD_JPEG=OFF \
      -DWITH_PNG=ON -DWITH_TIFF=OFF -DWITH_WEBP=OFF -DWITH_OPENJPEG=OFF -DWITH_OPENEXR=OFF \
      -DWITH_FFMPEG=OFF -DWITH_GSTREAMER=OFF -DWITH_GTK=OFF -DWITH_QT=OFF -DWITH_OPENCL=OFF \
      -DWITH_IPP=ON -DCPU_BASELINE=AVX2 -DCPU_DISPATCH=AVX512_SKX \
      -DBUILD_TESTS=OFF -DBUILD_PERF_TESTS=OFF -DBUILD_EXAMPLES=OFF -DBUILD_DOCS=OFF \
      -DBUILD_opencv_python3=OFF -DBUILD_opencv_java=OFF -DBUILD_opencv_apps=OFF \
 && ninja install

# Debug symbols are not needed at runtime and make the libraries much larger.
FROM opencv AS opencv-slim
RUN strip --strip-unneeded /opt/opencv/lib/libopencv_*.so.5.1.0

# ---------------------------------------------------------------------------
# Stage "dev": Rust toolchain + OpenCV, used for building and running tests
# ---------------------------------------------------------------------------
FROM rust:1-trixie AS dev
RUN apt-get update && apt-get install -y --no-install-recommends \
      clang libclang-dev pkg-config libjpeg62-turbo libpng16-16 \
    && rm -rf /var/lib/apt/lists/*
RUN rustup component add rustfmt clippy
COPY --from=opencv /opt/opencv /opt/opencv
ENV PKG_CONFIG_PATH=/opt/opencv/lib/pkgconfig \
    LD_LIBRARY_PATH=/opt/opencv/lib \
    OPENCV_LINK_PATHS=/opt/opencv/lib
WORKDIR /app

# ---------------------------------------------------------------------------
# Stage "chef": dependency-only builds are cached with cargo-chef
# ---------------------------------------------------------------------------
FROM dev AS chef
RUN cargo install cargo-chef --locked

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo chef prepare --recipe-path recipe.json

# ---------------------------------------------------------------------------
# Stage "build": the release binary
# ---------------------------------------------------------------------------
FROM chef AS build
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations
RUN cargo build --release --locked --bin facecheck

# ---------------------------------------------------------------------------
# Stage "models": face models, verified by sha256
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS models
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/download_models.sh /download_models.sh
RUN sh /download_models.sh /models

# ---------------------------------------------------------------------------
# Stage "runtime": the small final image
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends libjpeg62-turbo libpng16-16 \
    && rm -rf /var/lib/apt/lists/*
# Only the versioned libraries; ldconfig recreates the soname links.
COPY --from=opencv-slim /opt/opencv/lib/libopencv_*.so.5.1.0 /usr/local/lib/
RUN ldconfig
RUN useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin facecheck \
    && mkdir -p /app/data && chown -R facecheck /app
WORKDIR /app
COPY --from=build /app/target/release/facecheck /usr/local/bin/facecheck
COPY --from=models /models /app/models
USER 10001
ENV MODELS_DIR=/app/models
HEALTHCHECK --interval=15s --timeout=5s --start-period=20s --retries=3 CMD ["facecheck", "healthcheck"]
ENTRYPOINT ["facecheck"]
CMD ["serve"]
