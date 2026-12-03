# OpenWSA guest agent bundle (ADR-0013, ADR-0014; docs/design/guest-agent.md).
PRODUCT_PACKAGES += \
    OpenWSAAgent \
    privapp_permissions_org.openwsa.agent \
    default_permissions_org.openwsa.agent

# Allow the platform-signed agent to be enabled as IME / listener / a11y at first boot.
PRODUCT_SYSTEM_EXT_PROPERTIES += ro.openwsa.agent=1