# qdOS A/B boot (docs/how-it-works.md, "Boot"). qdboot wraps it as /boot.scr.
echo "QD: boot.scr on ${devtype} ${devnum}:${distro_bootpart}"
setenv qd_dev "${devtype} ${devnum}"
# Scratch for the state copies and the slot's cmdline, each used up before the next
# read and all of it before a kernel is loaded over it.
setenv qd_buf ${kernel_addr_r}
${devtype} dev ${devnum}
setenv qd_v1 0
setenv qd_v2 0
if part start ${qd_dev} state1 qd_lba1 && part start ${qd_dev} state2 qd_lba2; then
  setenv seq; setenv slot; setenv next
  if ${devtype} read ${qd_buf} ${qd_lba1} 8 && env import -c ${qd_buf} 0x1000 seq slot next; then
    if test -n "${seq}" && test "${slot}" = A -o "${slot}" = B && test "${next}" = A -o "${next}" = B; then
      setenv qd_v1 1; setenv qd_seq1 ${seq}; setenv qd_slot1 ${slot}; setenv qd_next1 ${next}
    fi
  fi
  setenv seq; setenv slot; setenv next
  if ${devtype} read ${qd_buf} ${qd_lba2} 8 && env import -c ${qd_buf} 0x1000 seq slot next; then
    if test -n "${seq}" && test "${slot}" = A -o "${slot}" = B && test "${next}" = A -o "${next}" = B; then
      setenv qd_v2 1; setenv qd_seq2 ${seq}; setenv qd_slot2 ${slot}; setenv qd_next2 ${next}
    fi
  fi
fi
setenv qd_cur 0
if test ${qd_v1} = 1; then setenv qd_cur 1; fi
if test ${qd_v2} = 1; then
  if test ${qd_cur} = 0; then setenv qd_cur 2; elif test 0x${qd_seq2} -gt 0x${qd_seq1}; then setenv qd_cur 2; fi
fi
setenv qd_extra
# The slot whose trial this run consumed, if any: it gets qd.trial.
setenv qd_trial
if test ${qd_cur} = 1; then
  setenv seq ${qd_seq1}; setenv slot ${qd_slot1}; setenv next ${qd_next1}; setenv qd_old ${qd_lba2}
elif test ${qd_cur} = 2; then
  setenv seq ${qd_seq2}; setenv slot ${qd_slot2}; setenv next ${qd_next2}; setenv qd_old ${qd_lba1}
else
  echo "QD: no valid state copy (v1=${qd_v1} v2=${qd_v2}); trying A then B"
  setenv slot A; setenv next A; setenv qd_extra " qd.state=lost"
fi
setenv qd_first ${slot}
if test ${qd_cur} != 0; then
  echo "QD: state copy${qd_cur}: seq=${seq} slot=${slot} next=${next} (v1=${qd_v1} v2=${qd_v2})"
  if test "${next}" != "${slot}"; then
    setexpr seq ${seq} + 1
    setenv qd_first ${next}
    setenv next ${slot}
    if env export -c -s 0x1000 ${qd_buf} seq slot next && ${devtype} write ${qd_buf} ${qd_old} 8; then
      echo "QD: trial of ${qd_first} consumed: wrote seq=${seq} next=${next} at block ${qd_old}"
      setenv qd_trial ${qd_first}
    else
      echo "QD: could not record the trial; booting committed slot ${slot}"
      setenv qd_first ${slot}
    fi
  fi
fi
part number ${qd_dev} data qd_dpn
part uuid ${qd_dev}:${qd_dpn} qd_root
if test ${qd_first} = A; then setenv qd_order "A B"; else setenv qd_order "B A"; fi
# The board's command that sets the card a faster clock, `after_dev` in its profile, which qdboot sets
# above this script. Not every card can be read at it. So all before this is read at U-Boot's own clock,
# and if the first slot fails, so is what comes after: that slot once more, then the other.
if test -n "${qd_after_dev}"; then setenv qd_order "${qd_first} ${qd_order}"; run qd_after_dev; fi
for s in ${qd_order}; do
  if test ${s} = A; then setenv qd_p slot-a; else setenv qd_p slot-b; fi
  # Else a look-up that fails would leave the other slot's.
  setenv qd_pn
  part number ${qd_dev} ${qd_p} qd_pn
  echo "QD: trying slot ${s} (${qd_p} = ${qd_dev}:${qd_pn})"
  setenv qd_ok 1
  # The slot's /cmdline is one line, "bootargs=<kernel command line>". Every slot has one, so one that
  # doesn't load is a failed read.
  setenv bootargs
  if load ${qd_dev}:${qd_pn} ${qd_buf} /cmdline; then env import -t ${qd_buf} ${filesize} bootargs; else setenv qd_ok 0; fi
  # The slot's own device tree, else U-Boot's. Loaded before the initrd, whose size
  # booti takes from filesize.
  setenv qd_fdt ${fdtcontroladdr}
  if load ${qd_dev}:${qd_pn} ${fdt_addr_r} /dtb; then
    setenv qd_fdt ${fdt_addr_r}
  elif test -e ${qd_dev}:${qd_pn} /dtb; then
    setenv qd_ok 0
  fi
  if test ${qd_ok} = 1 && load ${qd_dev}:${qd_pn} ${kernel_addr_r} /Image && load ${qd_dev}:${qd_pn} ${ramdisk_addr_r} /initrd; then
    # Taken now: the board's command below may load something and change filesize.
    setenv qd_initrd ${ramdisk_addr_r}:${filesize}
    # A "--" would hand everything after it to init, the parameters below included.
    setexpr bootargs gsub "(^| )--( |$)" " " "${bootargs}"
    setenv bootargs "${bootargs} panic=5 watchdog.open_timeout=60 gpt qd.slot=${s} qd.root=${qd_root}${qd_extra}"
    if test "${s}" = "${qd_trial}"; then setenv bootargs "${bootargs} qd.trial"; fi
    # The board's command before the kernel, `before_booti` in its profile, which qdboot
    # sets above this script. On the A7Z it starts the power-management core and writes
    # the trained DRAM parameters into the device tree at fdt_addr_r; without it Linux's
    # power-off and restart hang. So it runs only with the slot's own tree there, and
    # the boot goes on if it fails. Only once: a second time it hangs the A7Z, so a slot
    # tried after one whose kernel was refused starts without those parameters.
    if test -n "${qd_before_booti}" && test "${qd_fdt}" = "${fdt_addr_r}"; then
      run qd_before_booti || echo "QD: ${qd_before_booti} failed"
      setenv qd_before_booti
    fi
    echo "QD: booting slot ${s}: ${bootargs}"
    booti ${kernel_addr_r} ${qd_initrd} ${qd_fdt}
  fi
  echo "QD: slot ${s} failed"
  # Sets U-Boot's own clock back.
  ${devtype} dev ${devnum}
done
echo "QD: no slot booted; resetting"
reset
