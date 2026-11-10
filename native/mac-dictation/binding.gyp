{
  "targets": [
    {
      "target_name": "mac_dictation",
      "sources": [
        "mac_dictation.mm"
      ],
      "xcode_settings": {
        "CLANG_ENABLE_OBJC_ARC": "YES",
        "MACOSX_DEPLOYMENT_TARGET": "12.0",
        "OTHER_LDFLAGS": [
          "-framework AVFoundation",
          "-framework Speech",
          "-arch arm64",
          "-arch x86_64"
        ],
        "OTHER_CFLAGS": [
          "-arch arm64",
          "-arch x86_64"
        ],
        "OTHER_CPLUSPLUSFLAGS": [
          "-arch arm64",
          "-arch x86_64"
        ]
      }
    }
  ]
}
