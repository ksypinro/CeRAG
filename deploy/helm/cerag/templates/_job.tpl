{{/* The pod spec shared by the catalogue jobs: configuration, secrets and a scratch cache. */}}
{{- define "cerag.jobPod" -}}
restartPolicy: Never
securityContext:
  runAsNonRoot: true
  runAsUser: 65532
  fsGroup: 65532
containers:
  - name: {{ .name }}
    image: "{{ .root.Values.image.repository }}:{{ .root.Values.image.tag }}"
    imagePullPolicy: {{ .root.Values.image.pullPolicy }}
    command: ["cerag"]
    args: {{ toJson .args }}
    env:
      - name: CERAG_PG_PASSWORD
        valueFrom:
          secretKeyRef:
            name: {{ .root.Values.catalog.passwordSecret.name }}
            key: {{ .root.Values.catalog.passwordSecret.key }}
      - name: CERAG_S3_ACCESS_KEY
        valueFrom:
          secretKeyRef:
            name: {{ .root.Values.objectStorage.credentialsSecret.name }}
            key: {{ .root.Values.objectStorage.credentialsSecret.accessKeyKey }}
      - name: CERAG_S3_SECRET_KEY
        valueFrom:
          secretKeyRef:
            name: {{ .root.Values.objectStorage.credentialsSecret.name }}
            key: {{ .root.Values.objectStorage.credentialsSecret.secretKeyKey }}
    securityContext:
      allowPrivilegeEscalation: false
      readOnlyRootFilesystem: true
      capabilities:
        drop: ["ALL"]
    volumeMounts:
      - name: config
        mountPath: /etc/cerag/server.toml
        subPath: server.toml
        readOnly: true
      - name: kek
        mountPath: /etc/cerag/kek
        readOnly: true
      {{- if .root.Values.objectStorage.caSecret }}
      - name: ca
        mountPath: /etc/cerag/ca
        readOnly: true
      {{- end }}
      - name: cache
        mountPath: /var/cache/cerag
volumes:
  - name: config
    configMap:
      name: {{ .root.Release.Name }}-server
  - name: kek
    secret:
      secretName: {{ .root.Values.encryption.kekSecret }}
      defaultMode: 0400
  {{- if .root.Values.objectStorage.caSecret }}
  - name: ca
    secret:
      secretName: {{ .root.Values.objectStorage.caSecret }}
  {{- end }}
  - name: cache
    emptyDir:
      sizeLimit: {{ .root.Values.cache.sizeLimit }}
{{- end -}}
