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
