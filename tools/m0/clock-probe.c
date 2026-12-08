/*
 * 跨 vCPU 时钟探针：在客机里逐 CPU 采样 (TSC, CLOCK_MONOTONIC)。
 *
 * 为什么这样测：WHP 把同一份 TSC 交给所有 vCPU，客机的 CLOCK_MONOTONIC 由 TSC
 * 换算而来（clocksource=tsc）。拟合出每个 vCPU 的“ns 对 TSC”斜率：斜率差是两个
 * vCPU 计时速率之差（ppm）；把各 vCPU 换算到同一个 TSC 时刻，读数差是 vCPU 之间的
 * 时钟偏移（ns）。两轮之间隔若干秒，偏移的变化即相对漂移。
 *
 * 噪声处理：宿主机偶尔把 vCPU 切走，rdtsc 与 clock_gettime 之间被打断的那一对采样
 * 会向前偏几十到上百微秒。拟合先取首尾均值求斜率，再按残差迭代剔除超过 20 µs 的
 * 采样，最后在剩下的采样上做最小二乘，偏移取第一个保留采样的残差。进程用
 * SCHED_FIFO 运行，减少被客机后台任务抢占的机会。
 *
 * 构建（WSL）：
 *   gcc -O2 -static -s -o clock-probe clock-probe.c
 * 运行：
 *   ./clock-probe [每个 CPU 的采样窗口秒数，默认 1.5] [两轮间隔秒数，默认 10]
 *
 * 每行输出一个 CPU、一轮：
 *   cpu0 round0 samples=... kept=... span_ms=... slope_ns_per_cycle=... mhz=... \
 *        slope_ppm=... offset_ns=... maxres_ns=...
 * slope_ppm 与 offset_ns 以第 0 个 CPU 为基准，offset 取该轮第一个保留采样处的 TSC。
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <time.h>
#include <sched.h>
#include <unistd.h>

#define MAXCPU 64
#define MAXSAMPLES 16384
#define EDGE 16
#define TRIM_NS 20000.0

struct sample {
    uint64_t tsc;
    uint64_t ns;
    int keep;
    double resid;
};

static inline uint64_t
mono_ns(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

static inline uint64_t
rdtsc(void)
{
    uint32_t lo, hi;
    __asm__ __volatile__("rdtsc" : "=a"(lo), "=d"(hi));
    return ((uint64_t)hi << 32) | (uint64_t)lo;
}

static void
realtime(void)
{
    struct sched_param p;
    p.sched_priority = 10;
    if (sched_setscheduler(0, SCHED_FIFO, &p) != 0)
        perror("sched_setscheduler");
}

static int
pin_cpu(int cpu)
{
    cpu_set_t set;
    CPU_ZERO(&set);
    CPU_SET(cpu, &set);
    return sched_setaffinity(0, sizeof(set), &set);
}

/* 首尾 EDGE 个采样的均值给初值，再在剔除离群点后的采样上最小二乘。 */
static int
estimate(struct sample *s, int n, double *slope, double *maxres, int *kept, int *anchor)
{
    if (n < 4 * EDGE)
        return -1;

    long double head_t = 0, head_n = 0, tail_t = 0, tail_n = 0;
    for (int i = 0; i < EDGE; i++) {
        head_t += (long double)s[i].tsc;
        head_n += (long double)s[i].ns;
        tail_t += (long double)s[n - 1 - i].tsc;
        tail_n += (long double)s[n - 1 - i].ns;
    }
    head_t /= EDGE;
    head_n /= EDGE;
    tail_t /= EDGE;
    tail_n /= EDGE;
    if (tail_t <= head_t)
        return -1;

    double b = (double)((tail_n - head_n) / (tail_t - head_t));
    int first = -1;

    for (int pass = 0; pass < 3; pass++) {
        long double mt = 0, mn = 0, stt = 0, stn = 0;
        int cnt = 0;
        for (int i = 0; i < n; i++) {
            long double r = (long double)s[i].ns - head_n - (long double)b * ((long double)s[i].tsc - head_t);
            double ar = (double)(r < 0 ? -r : r);
            s[i].resid = (double)r;
            s[i].keep = (pass == 0) ? 1 : (ar <= TRIM_NS);
            if (ar > TRIM_NS)
                s[i].keep = 0;
            if (s[i].keep) {
                if (first < 0 || i < first)
                    first = i;
                long double t = (long double)(s[i].tsc - s[0].tsc);
                long double v = (long double)(s[i].ns - s[0].ns);
                mt += t;
                mn += v;
                stt += t * t;
                stn += t * v;
                cnt++;
            }
        }
        if (cnt < 4 * EDGE)
            return -1;
        mt /= cnt;
        mn /= cnt;
        long double var = stt / cnt - mt * mt;
        if (var <= 0)
            return -1;
        b = (double)((stn / cnt - mt * mn) / var);
    }

    double mr = 0;
    int keptn = 0;
    for (int i = 0; i < n; i++) {
        if (!s[i].keep)
            continue;
        keptn++;
        double ar = s[i].resid < 0 ? -s[i].resid : s[i].resid;
        if (ar > mr)
            mr = ar;
    }
    if (first < 0)
        return -1;
    *slope = b;
    *maxres = mr;
    *kept = keptn;
    *anchor = first;
    return 0;
}

int
main(int argc, char **argv)
{
    double window = argc > 1 ? atof(argv[1]) : 1.5;
    double gap = argc > 2 ? atof(argv[2]) : 10.0;
    int ncpu = (int)sysconf(_SC_NPROCESSORS_ONLN);
    if (ncpu > MAXCPU)
        ncpu = MAXCPU;
    if (ncpu < 1)
        ncpu = 1;

    realtime();

    static struct sample samples[MAXCPU][MAXSAMPLES];
    int counts[MAXCPU], kept[MAXCPU], anchor[MAXCPU];
    double slope[MAXCPU], maxres[MAXCPU];

    for (int round = 0; round < 2; round++) {
        for (int cpu = 0; cpu < ncpu; cpu++) {
            if (pin_cpu(cpu) != 0) {
                fprintf(stderr, "cpu%d: sched_setaffinity 失败\n", cpu);
                return 1;
            }
            int n = 0;
            uint64_t t0 = mono_ns();
            while (n < MAXSAMPLES && (mono_ns() - t0) < (uint64_t)(window * 1e9)) {
                struct timespec pause = { 0, 500000 }; /* 500 µs */
                samples[cpu][n].tsc = rdtsc();
                samples[cpu][n].ns = mono_ns();
                n++;
                nanosleep(&pause, NULL);
            }
            counts[cpu] = n;
            if (estimate(samples[cpu], n, &slope[cpu], &maxres[cpu], &kept[cpu], &anchor[cpu]) != 0) {
                fprintf(stderr, "cpu%d: 有效采样太少，无法求斜率\n", cpu);
                return 1;
            }
        }

        /* 每个 CPU 用前 50 个保留采样的均值定位读数，避免单个被打断的采样主导偏移。 */
        long double rel_ns[MAXCPU], rel_tsc[MAXCPU];
        for (int cpu = 0; cpu < ncpu; cpu++) {
            long double sn = 0, st = 0;
            int k = 0;
            for (int i = 0; i < counts[cpu] && k < 50; i++) {
                if (!samples[cpu][i].keep)
                    continue;
                sn += (long double)(int64_t)(samples[cpu][i].ns - samples[cpu][0].ns);
                st += (long double)(int64_t)(samples[cpu][i].tsc - samples[cpu][0].tsc);
                k++;
            }
            rel_ns[cpu] = sn / k;
            rel_tsc[cpu] = st / k;
        }

        for (int cpu = 0; cpu < ncpu; cpu++) {
            /* 换算到第 0 个 CPU 这 50 个采样的平均 TSC 时刻，与该时刻的基准读数相减。 */
            long double base_ns = (long double)(int64_t)(samples[cpu][0].ns - samples[0][0].ns);
            long double base_tsc = (long double)(int64_t)(samples[cpu][0].tsc - samples[0][0].tsc);
            long double v = base_ns + rel_ns[cpu] -
                            (long double)slope[cpu] * (base_tsc + rel_tsc[cpu] - rel_tsc[0]);
            long double v0 = rel_ns[0];
            double offset = (double)(v - v0);
            double ppm = slope[0] != 0 ? (slope[cpu] - slope[0]) / slope[0] * 1e6 : 0;
            double span = (double)(samples[cpu][counts[cpu] - 1].ns - samples[cpu][0].ns) / 1e6;
            printf("cpu%d round%d samples=%d kept=%d span_ms=%.3f slope_ns_per_cycle=%.12f "
                   "mhz=%.3f slope_ppm=%.2f offset_ns=%.1f maxres_ns=%.1f\n",
                   cpu, round, counts[cpu], kept[cpu], span, slope[cpu],
                   slope[cpu] > 0 ? 1000.0 / slope[cpu] : 0.0, ppm, offset, maxres[cpu]);
        }
        fflush(stdout);
        if (round == 0)
            usleep((useconds_t)(gap * 1e6));
    }
    return 0;
}

