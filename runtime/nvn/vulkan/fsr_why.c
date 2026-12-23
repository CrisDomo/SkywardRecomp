#include "fsr_why.h"

#include <ctype.h>
#include <math.h>

const char *fsr_why_text(FsrWhy why)
{
    switch (why) {
    case FSR_OK:              return "available";
    case FSR_SWITCH_OFF:      return "LARECOMP_VK_FSR=0";
    case FSR_NO_DLL:          return "AMD FidelityFX DLLs not found: put them beside the exe";
    case FSR_NO_ENTRYPOINTS:  return "AMD DLL lacks the FidelityFX API";
    case FSR_NO_EXTENSION:    return "no shaderFloat16 (FSR 4's compute shaders need it)";
    case FSR_UNSUPPORTED_GPU: return "AMD's loader lists no FSR 3.1 / 4 upscaler for this GPU";
    case FSR_NO_DEPTH:        return "scene depth is not a 32-bit float depth image";
    default:                  return "unknown";
    }
}

static bool version_parts(const char *name, int v[3])
{
    if (!name) return false;
    v[0] = v[1] = v[2] = 0;
    // AMD names are "4.0.0" / "3.1.4"; tolerate a label in front ("FSR 4.0.0").
    while (*name && !isdigit((unsigned char)*name)) name++;
    int n = 0;
    while (n < 3 && isdigit((unsigned char)*name)) {
        v[n++] = *name++ - '0';
        if (*name == '.') name++;
        else break;
    }
    return n >= 2;
}

int fsr_version_kind(const char *name)
{
    int v[3];
    if (!version_parts(name, v)) return 0;
    if (v[0] == 4) return 4;
    if (v[0] == 3 && v[1] >= 1) return 3;
    return 0;
}

bool fsr_version_better(const char *best, const char *candidate)
{
    int b[3], c[3];
    if (!version_parts(candidate, c)) return false;
    if (!version_parts(best, b)) return true;
    if (c[0] != b[0]) return c[0] > b[0];   // FSR 4 wins over 3.x on every GPU it is offered for
    for (int i = 1; i < 3; i++) if (c[i] != b[i]) return c[i] > b[i];
    return false;                            // keep the first of equal versions (AMD lists Auto first)
}

// Row-major 4x4 inverse by Gauss-Jordan, out = A^-1. False for a singular view.
static bool invert4(const double a[16], double out[16])
{
    double m[4][8];
    for (int r = 0; r < 4; r++) {
        for (int c = 0; c < 4; c++) { m[r][c] = a[r * 4 + c]; m[r][4 + c] = r == c ? 1.0 : 0.0; }
    }
    for (int col = 0; col < 4; col++) {
        int pivot = col;
        for (int r = col + 1; r < 4; r++) if (fabs(m[r][col]) > fabs(m[pivot][col])) pivot = r;
        if (fabs(m[pivot][col]) < 1e-12) return false;
        if (pivot != col) for (int c = 0; c < 8; c++) { double t = m[col][c]; m[col][c] = m[pivot][c]; m[pivot][c] = t; }
        double d = m[col][col];
        for (int c = 0; c < 8; c++) m[col][c] /= d;
        for (int r = 0; r < 4; r++) if (r != col) {
            double f = m[r][col];
            if (!f) continue;
            for (int c = 0; c < 8; c++) m[r][c] -= f * m[col][c];
        }
    }
    for (int r = 0; r < 4; r++) for (int c = 0; c < 4; c++) out[r * 4 + c] = m[r][4 + c];
    return true;
}

bool fsr_camera_planes(const double vp[16], const float view[16], double *near_z, double *far_z, double *fov_y)
{
    if (!vp || !view || !near_z || !far_z || !fov_y) return false;
    double inv[16], vd[16];
    for (int i = 0; i < 16; i++) vd[i] = view[i];
    if (!invert4(vd, inv)) return false;
    double p[16];
    for (int r = 0; r < 4; r++) for (int c = 0; c < 4; c++) {
        double s = 0;
        for (int k = 0; k < 4; k++) s += vp[r * 4 + k] * inv[k * 4 + c];
        p[r * 4 + c] = s;
    }
    // OpenGL-style perspective: p[11] = -1, p[10] = -(f+n)/(f-n), p[14] = -2fn/(f-n), p[5] = 1/tan(fovy/2).
    if (fabs(p[11] + 1.0) > 1e-3 || fabs(p[5]) < 1e-6) return false;
    double n = p[14] / (p[10] - 1.0), f = p[14] / (p[10] + 1.0);
    if (!(n > 0.0) || !(f > n) || n > 1e6 || f > 1e7) return false;
    *near_z = n;
    *far_z = f;
    *fov_y = 2.0 * atan2(1.0, p[5]);
    return true;
}
